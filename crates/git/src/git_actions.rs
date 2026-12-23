//! Committing a thread's work, pushing it and opening a pull request: which
//! of these a folder's state allows, what each sends, and how a run goes.
//!
//! Ported from `buildMenuItems`, `resolveQuickAction` and
//! `requiresDefaultBranchConfirmation` in
//! `upstream/packages/client-runtime/src/state/gitActions.ts` and
//! `upstream/apps/web/src/components/GitActionsControl.logic.ts`. tern does
//! not pull or publish a repository, so those choices only say why nothing
//! else fits.

use tern_protocol::git::{
    ActionPhase, ActionProgressEvent, RunStackedActionInput, RunStackedActionResult, StackedAction,
    StepStatus,
};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::PullRequestState;
use tern_protocol::vcs::VcsStatus;

/// What the main Git control says it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    Commit,
    CommitPush,
    CommitPushPr,
    Push,
    PushPr,
    CreatePr,
    Pull,
    Sync,
    Publish,
}

/// Why the main Git control does nothing now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// An action is running.
    Busy,
    /// The folder's state has not been read yet, or is being read again.
    NoStatus,
    /// The last read of the folder's state failed, so what shows may be out
    /// of date.
    ReadFailed,
    /// No branch is checked out.
    Detached,
    /// The branch has nothing to commit, push or open a pull request for.
    UpToDate,
    NothingToPush,
    /// The branch and its remote both have commits the other does not.
    Diverged,
    /// Its remote has commits the branch does not.
    Behind,
    /// The repository has no remote to push to.
    NoRemote,
}

/// The one action the folder's state suggests, as upstream's quick action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickAction {
    pub label: Label,
    /// What it runs, or `None` when it runs nothing.
    pub action: Option<StackedAction>,
    pub reason: Option<Reason>,
}

impl QuickAction {
    fn run(label: Label, action: StackedAction) -> Self {
        Self {
            label,
            action: Some(action),
            reason: None,
        }
    }

    fn hint(label: Label, reason: Reason) -> Self {
        Self {
            label,
            action: None,
            reason: Some(reason),
        }
    }
}

/// Whether the branch's pull request is open.
fn has_open_pr(status: &VcsStatus) -> bool {
    status
        .pr
        .as_ref()
        .is_some_and(|pr| pr.state == PullRequestState::Open)
}

/// Commits the branch has that the default branch does not.
fn ahead_of_default(status: &VcsStatus) -> u32 {
    status.ahead_of_default_count.unwrap_or(status.ahead_count)
}

/// The action the folder's state suggests, or why there is none.
pub fn quick_action(status: Option<&VcsStatus>, busy: bool) -> QuickAction {
    let Some(status) = status.filter(|_| !busy) else {
        let reason = if busy { Reason::Busy } else { Reason::NoStatus };
        return QuickAction::hint(Label::Commit, reason);
    };
    if status.ref_name.is_none() {
        return QuickAction::hint(Label::Commit, Reason::Detached);
    }
    let open_pr = has_open_pr(status);
    let ahead = status.ahead_count > 0;
    let behind = status.behind_count > 0;
    let stays = open_pr || status.is_default_ref;

    if status.has_working_tree_changes {
        if behind || (!status.has_upstream && !status.has_primary_remote) {
            return QuickAction::run(Label::Commit, StackedAction::Commit);
        }
        if stays {
            return QuickAction::run(Label::CommitPush, StackedAction::CommitPush);
        }
        return QuickAction::run(Label::CommitPushPr, StackedAction::CommitPushPr);
    }

    if !status.has_upstream {
        if !status.has_primary_remote {
            return QuickAction::hint(Label::Publish, Reason::NoRemote);
        }
        if !ahead {
            if open_pr {
                return QuickAction::hint(Label::Commit, Reason::UpToDate);
            }
            return QuickAction::hint(Label::Push, Reason::NothingToPush);
        }
        if stays {
            return QuickAction::run(Label::Push, StackedAction::Push);
        }
        return QuickAction::run(Label::PushPr, StackedAction::CreatePr);
    }

    if ahead && behind {
        return QuickAction::hint(Label::Sync, Reason::Diverged);
    }
    if behind {
        return QuickAction::hint(Label::Pull, Reason::Behind);
    }
    if ahead {
        if stays {
            return QuickAction::run(Label::Push, StackedAction::Push);
        }
        return QuickAction::run(Label::PushPr, StackedAction::CreatePr);
    }
    if !open_pr && ahead_of_default(status) > 0 && !status.is_default_ref {
        return QuickAction::run(Label::CreatePr, StackedAction::CreatePr);
    }
    QuickAction::hint(Label::Commit, Reason::UpToDate)
}

/// The choices of the Git menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuItem {
    Commit,
    Push,
    CreatePr,
}

impl MenuItem {
    /// What the choice runs.
    pub fn action(self) -> StackedAction {
        match self {
            MenuItem::Commit => StackedAction::Commit,
            MenuItem::Push => StackedAction::Push,
            MenuItem::CreatePr => StackedAction::CreatePr,
        }
    }
}

/// The Git menu's choices, each with whether it can run now. A repository
/// with no remote can only commit, and a branch whose pull request is open
/// has no pull request to create.
pub fn menu(status: Option<&VcsStatus>, busy: bool) -> Vec<(MenuItem, bool)> {
    let Some(status) = status else {
        return Vec::new();
    };
    let has_branch = status.ref_name.is_some();
    let open_pr = has_open_pr(status);
    let behind = status.behind_count > 0;
    let can_reach_remote = status.has_upstream || status.has_primary_remote;
    let can_commit = !busy && status.has_working_tree_changes;
    let can_push = !busy && has_branch && !behind && status.ahead_count > 0 && can_reach_remote;
    let can_create_pr = !busy
        && has_branch
        && !open_pr
        && ahead_of_default(status) > 0
        && !behind
        && can_reach_remote;

    let mut items = vec![(MenuItem::Commit, can_commit)];
    if !status.has_primary_remote {
        return items;
    }
    items.push((MenuItem::Push, can_push));
    if !open_pr {
        items.push((MenuItem::CreatePr, can_create_pr));
    }
    items
}

/// The quick action and the menu for `status`. While `unsettled` says why
/// the status may be out of date, as while it is read again, the quick
/// action keeps its label, so the row stays as it is, but starts nothing and
/// says why, and every item of the menu is off.
pub fn offers(
    status: &VcsStatus,
    busy: bool,
    unsettled: Option<Reason>,
) -> (QuickAction, Vec<(MenuItem, bool)>) {
    let quick = quick_action(Some(status), busy);
    let items = menu(Some(status), busy);
    match unsettled.filter(|_| !busy) {
        Some(reason) => (
            QuickAction::hint(quick.label, reason),
            items.into_iter().map(|(item, _)| (item, false)).collect(),
        ),
        None => (quick, items),
    }
}

/// Whether the action makes a commit, so it takes a commit message.
pub fn commits(action: StackedAction) -> bool {
    matches!(
        action,
        StackedAction::Commit | StackedAction::CommitPush | StackedAction::CommitPushPr
    )
}

/// Whether the action needs the user's word first: it pushes, or opens a
/// pull request from, the repository's default branch.
pub fn confirms_default_branch(action: StackedAction, is_default_ref: bool) -> bool {
    is_default_ref && action != StackedAction::Commit
}

/// Whether the action can commit on a new branch instead of the default
/// one. The server names that branch from the commit, so it must commit
/// changes.
pub fn can_use_feature_branch(action: StackedAction, status: Option<&VcsStatus>) -> bool {
    commits(action) && status.is_none_or(|status| status.has_working_tree_changes)
}

/// A new id for an action, which its progress events carry.
pub fn new_action_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// What the action sends. A blank message lets the server write one.
pub struct Request<'a> {
    pub action_id: String,
    pub cwd: &'a str,
    pub action: StackedAction,
    pub commit_message: &'a str,
    pub feature_branch: bool,
    pub thread: Option<&'a ThreadId>,
    pub project: Option<&'a ProjectId>,
}

impl Request<'_> {
    pub fn input(&self) -> RunStackedActionInput {
        let message = self.commit_message.trim();
        RunStackedActionInput {
            action_id: self.action_id.clone(),
            cwd: self.cwd.to_owned(),
            action: self.action,
            commit_message: (commits(self.action) && !message.is_empty())
                .then(|| message.to_owned()),
            feature_branch: self.feature_branch,
            thread_id: self.thread.cloned(),
            project_id: self.project.cloned(),
        }
    }
}

/// Where a running action is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The step under way.
    pub phase: Option<ActionPhase>,
    /// The Git hook running, if one is.
    pub hook: Option<String>,
    /// The last line Git or a hook printed.
    pub output: Option<String>,
}

/// How an action ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Finished(Summary),
    /// What the server said went wrong.
    Failed(String),
}

impl Progress {
    /// Takes in one event of the action, and returns how it ended once it
    /// has.
    pub fn apply(&mut self, event: ActionProgressEvent) -> Option<Outcome> {
        match event {
            ActionProgressEvent::PhaseStarted { phase, .. } => {
                self.phase = Some(phase);
                self.hook = None;
            }
            ActionProgressEvent::HookStarted { hook_name, .. } => self.hook = Some(hook_name),
            ActionProgressEvent::HookFinished { .. } => self.hook = None,
            ActionProgressEvent::HookOutput { text, .. } => self.output = Some(text),
            ActionProgressEvent::ActionFinished { result, .. } => {
                return Some(Outcome::Finished(Summary::of(&result)));
            }
            ActionProgressEvent::ActionFailed { message, .. } => {
                return Some(Outcome::Failed(message));
            }
            ActionProgressEvent::ActionStarted { .. } | ActionProgressEvent::Other => {}
        }
        None
    }
}

/// The action running for the thread on screen, one at a time, and what the
/// last one did.
#[derive(Debug, Default)]
pub struct Runs {
    running: Option<Running>,
    /// What the last action did, in which folder, for a while.
    report: Option<(String, Summary)>,
}

#[derive(Debug)]
struct Running {
    id: String,
    folder: String,
    progress: Progress,
}

/// Why an action failed, and the step it was at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub phase: Option<ActionPhase>,
    pub reason: String,
}

impl Runs {
    /// The action with this id started in `folder`.
    pub fn start(&mut self, id: String, folder: String) {
        self.running = Some(Running {
            id,
            folder,
            progress: Progress::default(),
        });
        self.report = None;
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Where the action running in `folder` is.
    pub fn progress(&self, folder: &str) -> Option<&Progress> {
        self.running
            .as_ref()
            .filter(|running| running.folder == folder)
            .map(|running| &running.progress)
    }

    /// What the last action did in `folder`, while that shows.
    pub fn report(&self, folder: &str) -> Option<&Summary> {
        self.report
            .as_ref()
            .filter(|(ran_in, _)| ran_in == folder)
            .map(|(_, summary)| summary)
    }

    /// Lets go of what the last action did, once it showed long enough.
    pub fn clear_report(&mut self) {
        self.report = None;
    }

    /// Takes in a step of the running action, and returns how it ended once
    /// it has. Another action's steps change nothing.
    pub fn follow(&mut self, event: ActionProgressEvent) -> Option<Result<(), Failed>> {
        let running = self.running.as_mut()?;
        if event.action_id() != Some(running.id.as_str()) {
            return None;
        }
        let result = match running.progress.apply(event)? {
            Outcome::Finished(summary) => Ok(summary),
            Outcome::Failed(reason) => Err(reason),
        };
        self.end(result)
    }

    /// Ends the action with this id, if it still runs, as its stream ended
    /// without saying how: with `error` when the server refused it.
    pub fn stream_ended(&mut self, id: &str, error: Option<String>) -> Option<Result<(), Failed>> {
        self.running.as_ref().filter(|running| running.id == id)?;
        self.end(error.map_or_else(|| Ok(Summary::default()), Err))
    }

    fn end(&mut self, result: Result<Summary, String>) -> Option<Result<(), Failed>> {
        let running = self.running.take()?;
        Some(match result {
            Ok(summary) => {
                self.report = Some((running.folder, summary));
                Ok(())
            }
            Err(reason) => Err(Failed {
                phase: running.progress.phase,
                reason,
            }),
        })
    }
}

/// What a finished action did, for the line that reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// The branch it created to commit on.
    pub branch: Option<String>,
    /// The commit it made, by its short hash.
    pub commit: Option<String>,
    /// The remote branch it pushed to.
    pub pushed_to: Option<String>,
    pub pull_request: Option<CreatedPullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedPullRequest {
    pub number: Option<u64>,
    pub url: String,
    /// False when one was open for the branch already.
    pub created: bool,
}

impl Summary {
    pub fn of(result: &RunStackedActionResult) -> Self {
        let pull_request = match result.pr.status {
            StepStatus::Created | StepStatus::OpenedExisting => {
                result.pr.url.clone().map(|url| CreatedPullRequest {
                    number: result.pr.number,
                    url,
                    created: result.pr.status == StepStatus::Created,
                })
            }
            _ => None,
        };
        Self {
            branch: (result.branch.status == StepStatus::Created)
                .then(|| result.branch.name.clone())
                .flatten(),
            commit: (result.commit.status == StepStatus::Created)
                .then(|| {
                    let sha = result.commit.commit_sha.as_deref()?;
                    Some(sha.chars().take(7).collect())
                })
                .flatten(),
            pushed_to: (result.push.status == StepStatus::Pushed)
                .then(|| result.push.upstream_branch.clone())
                .flatten(),
            pull_request,
        }
    }

    /// Whether the action changed nothing, as when everything was pushed
    /// already.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::vcs::StatusPullRequest;

    /// A feature branch with changes, a remote and nothing pushed yet.
    fn feature() -> VcsStatus {
        VcsStatus {
            is_repo: true,
            has_primary_remote: true,
            is_default_ref: false,
            ref_name: Some("feature".into()),
            has_working_tree_changes: true,
            working_tree: Default::default(),
            has_upstream: false,
            ahead_count: 0,
            behind_count: 0,
            ahead_of_default_count: Some(0),
            pr: None,
        }
    }

    fn open_pr() -> Option<StatusPullRequest> {
        Some(StatusPullRequest {
            number: 3,
            url: "https://github.com/example/sample/pull/3".into(),
            state: PullRequestState::Open,
        })
    }

    fn quick(status: &VcsStatus) -> (Label, Option<StackedAction>, Option<Reason>) {
        let action = quick_action(Some(status), false);
        (action.label, action.action, action.reason)
    }

    #[test]
    fn changes_on_a_feature_branch_go_all_the_way_to_a_pull_request() {
        assert_eq!(
            quick(&feature()),
            (Label::CommitPushPr, Some(StackedAction::CommitPushPr), None)
        );
    }

    #[test]
    fn changes_stop_at_the_push_on_the_default_branch_or_with_a_pull_request_open() {
        let default = VcsStatus {
            is_default_ref: true,
            ref_name: Some("main".into()),
            ..feature()
        };
        assert_eq!(
            quick(&default),
            (Label::CommitPush, Some(StackedAction::CommitPush), None)
        );
        let reviewed = VcsStatus {
            pr: open_pr(),
            ..feature()
        };
        assert_eq!(
            quick(&reviewed),
            (Label::CommitPush, Some(StackedAction::CommitPush), None)
        );
    }

    #[test]
    fn changes_only_commit_without_a_remote_or_behind_it() {
        let local = VcsStatus {
            has_primary_remote: false,
            ..feature()
        };
        assert_eq!(
            quick(&local),
            (Label::Commit, Some(StackedAction::Commit), None)
        );
        let behind = VcsStatus {
            has_upstream: true,
            behind_count: 2,
            ..feature()
        };
        assert_eq!(
            quick(&behind),
            (Label::Commit, Some(StackedAction::Commit), None)
        );
    }

    #[test]
    fn local_commits_push_and_open_a_pull_request() {
        let committed = VcsStatus {
            has_working_tree_changes: false,
            ahead_count: 1,
            ahead_of_default_count: Some(1),
            ..feature()
        };
        assert_eq!(
            quick(&committed),
            (Label::PushPr, Some(StackedAction::CreatePr), None)
        );
        let tracked = VcsStatus {
            has_upstream: true,
            ..committed.clone()
        };
        assert_eq!(
            quick(&tracked),
            (Label::PushPr, Some(StackedAction::CreatePr), None)
        );
        let reviewed = VcsStatus {
            pr: open_pr(),
            ..tracked
        };
        assert_eq!(
            quick(&reviewed),
            (Label::Push, Some(StackedAction::Push), None)
        );
    }

    #[test]
    fn a_pushed_branch_opens_its_pull_request_until_one_is_open() {
        let pushed = VcsStatus {
            has_working_tree_changes: false,
            has_upstream: true,
            ahead_of_default_count: Some(1),
            ..feature()
        };
        assert_eq!(
            quick(&pushed),
            (Label::CreatePr, Some(StackedAction::CreatePr), None)
        );
        let reviewed = VcsStatus {
            pr: open_pr(),
            ..pushed.clone()
        };
        assert_eq!(
            quick(&reviewed),
            (Label::Commit, None, Some(Reason::UpToDate))
        );
        let merged = VcsStatus {
            ahead_of_default_count: Some(0),
            ..pushed
        };
        assert_eq!(
            quick(&merged),
            (Label::Commit, None, Some(Reason::UpToDate))
        );
    }

    #[test]
    fn states_tern_cannot_act_on_say_why() {
        let clean = VcsStatus {
            has_working_tree_changes: false,
            ..feature()
        };
        assert_eq!(
            quick(&clean),
            (Label::Push, None, Some(Reason::NothingToPush))
        );
        let detached = VcsStatus {
            ref_name: None,
            ..feature()
        };
        assert_eq!(
            quick(&detached),
            (Label::Commit, None, Some(Reason::Detached))
        );
        let tracked = VcsStatus {
            has_upstream: true,
            ..clean.clone()
        };
        let diverged = VcsStatus {
            ahead_count: 1,
            behind_count: 1,
            ..tracked.clone()
        };
        assert_eq!(
            quick(&diverged),
            (Label::Sync, None, Some(Reason::Diverged))
        );
        let behind = VcsStatus {
            behind_count: 1,
            ..tracked
        };
        assert_eq!(quick(&behind), (Label::Pull, None, Some(Reason::Behind)));
        let unpublished = VcsStatus {
            has_primary_remote: false,
            ..clean
        };
        assert_eq!(
            quick(&unpublished),
            (Label::Publish, None, Some(Reason::NoRemote))
        );
        assert_eq!(quick_action(None, false).reason, Some(Reason::NoStatus));
        assert_eq!(
            quick_action(Some(&feature()), true).reason,
            Some(Reason::Busy)
        );
    }

    #[test]
    fn an_unsettled_status_keeps_the_label_but_offers_nothing_to_start() {
        let dirty = VcsStatus {
            has_working_tree_changes: true,
            ..feature()
        };
        let (ready, items) = offers(&dirty, false, None);
        assert!(ready.action.is_some());
        assert!(items.iter().any(|(_, enabled)| *enabled));
        for reason in [Reason::NoStatus, Reason::ReadFailed] {
            let (held, items) = offers(&dirty, false, Some(reason));
            assert_eq!(held.label, ready.label);
            assert_eq!(held.action, None);
            assert_eq!(held.reason, Some(reason));
            assert!(items.iter().all(|(_, enabled)| !enabled));
        }
        // A running action says so first.
        let (busy, _) = offers(&dirty, true, Some(Reason::NoStatus));
        assert_eq!(busy.reason, Some(Reason::Busy));
    }

    #[test]
    fn the_menu_offers_what_the_remote_and_pull_request_allow() {
        let committed = VcsStatus {
            ahead_count: 1,
            ahead_of_default_count: Some(1),
            ..feature()
        };
        assert_eq!(
            menu(Some(&committed), false),
            [
                (MenuItem::Commit, true),
                (MenuItem::Push, true),
                (MenuItem::CreatePr, true)
            ]
        );
        assert_eq!(
            menu(Some(&committed), true),
            [
                (MenuItem::Commit, false),
                (MenuItem::Push, false),
                (MenuItem::CreatePr, false)
            ]
        );
        let reviewed = VcsStatus {
            pr: open_pr(),
            ..committed.clone()
        };
        assert_eq!(
            menu(Some(&reviewed), false),
            [(MenuItem::Commit, true), (MenuItem::Push, true)]
        );
        let local = VcsStatus {
            has_primary_remote: false,
            ..committed.clone()
        };
        assert_eq!(menu(Some(&local), false), [(MenuItem::Commit, true)]);
        let behind = VcsStatus {
            has_upstream: true,
            behind_count: 1,
            has_working_tree_changes: false,
            ..committed
        };
        assert_eq!(
            menu(Some(&behind), false),
            [
                (MenuItem::Commit, false),
                (MenuItem::Push, false),
                (MenuItem::CreatePr, false)
            ]
        );
        assert!(menu(None, false).is_empty());
    }

    #[test]
    fn pushing_from_the_default_branch_asks_first() {
        for action in [
            StackedAction::Push,
            StackedAction::CreatePr,
            StackedAction::CommitPush,
            StackedAction::CommitPushPr,
        ] {
            assert!(confirms_default_branch(action, true));
            assert!(!confirms_default_branch(action, false));
        }
        assert!(!confirms_default_branch(StackedAction::Commit, true));
    }

    #[test]
    fn only_a_commit_of_changes_can_move_to_a_new_branch() {
        let status = feature();
        assert!(can_use_feature_branch(
            StackedAction::CommitPush,
            Some(&status)
        ));
        assert!(!can_use_feature_branch(StackedAction::Push, Some(&status)));
        let clean = VcsStatus {
            has_working_tree_changes: false,
            ..status
        };
        assert!(!can_use_feature_branch(
            StackedAction::CommitPush,
            Some(&clean)
        ));
    }

    #[test]
    fn each_choice_sends_its_action_and_a_trimmed_message() {
        let thread = ThreadId("t".into());
        let project = ProjectId("p".into());
        let request = Request {
            action_id: "a".into(),
            cwd: "/work",
            action: StackedAction::CommitPushPr,
            commit_message: "  feat: add a\n",
            feature_branch: true,
            thread: Some(&thread),
            project: Some(&project),
        };
        assert_eq!(
            request.input(),
            RunStackedActionInput {
                action_id: "a".into(),
                cwd: "/work".into(),
                action: StackedAction::CommitPushPr,
                commit_message: Some("feat: add a".into()),
                feature_branch: true,
                thread_id: Some(thread.clone()),
                project_id: Some(project.clone()),
            }
        );
        // A blank message leaves the server to write one, and an action
        // that does not commit sends none.
        let blank = Request {
            commit_message: " \n",
            feature_branch: false,
            ..request
        };
        assert_eq!(blank.input().commit_message, None);
        assert!(!blank.input().feature_branch);
        let push = Request {
            action: StackedAction::Push,
            commit_message: "ignored",
            ..blank
        };
        assert_eq!(push.input().commit_message, None);
        assert_eq!(push.input().action, StackedAction::Push);
    }

    /// Replays a recorded action through [`Progress`], with the progress
    /// after each event.
    fn replay(fixture: &str) -> (Vec<Progress>, Option<Outcome>) {
        let mut progress = Progress::default();
        let mut steps = Vec::new();
        let mut outcome = None;
        let values = fixture
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                _ => Vec::new(),
            });
        for value in values {
            let event = serde_json::from_value(value).unwrap();
            if let Some(ended) = progress.apply(event) {
                outcome = Some(ended);
            }
            steps.push(progress.clone());
        }
        (steps, outcome)
    }

    #[test]
    fn a_recorded_commit_and_push_reports_its_commit_and_branch() {
        let (steps, outcome) = replay(include_str!(
            "../../protocol/tests/fixtures/git-action-commit-push.jsonl"
        ));
        assert_eq!(steps[1].phase, Some(ActionPhase::Commit));
        assert_eq!(
            steps[2].output.as_deref(),
            Some("[feature 4da6ec4] feat: add a")
        );
        assert!(
            steps
                .iter()
                .any(|step| step.phase == Some(ActionPhase::Push))
        );
        assert_eq!(
            outcome,
            Some(Outcome::Finished(Summary {
                branch: None,
                commit: Some("4da6ec4".into()),
                pushed_to: Some("origin/feature".into()),
                pull_request: None,
            }))
        );
    }

    #[test]
    fn a_recorded_pull_request_without_a_forge_fails_with_the_server_reason() {
        let (steps, outcome) = replay(include_str!(
            "../../protocol/tests/fixtures/git-action-create-pr.jsonl"
        ));
        assert_eq!(steps.last().unwrap().phase, Some(ActionPhase::Pr));
        let Some(Outcome::Failed(message)) = outcome else {
            panic!("expected a failure, got {outcome:?}");
        };
        assert!(message.contains("No unknown source control provider"));
    }

    #[test]
    fn a_created_pull_request_is_in_the_summary() {
        let result: RunStackedActionResult = serde_json::from_value(serde_json::json!({
            "branch": { "status": "created", "name": "feat/add-a" },
            "commit": { "status": "skipped_no_changes" },
            "push": { "status": "skipped_up_to_date" },
            "pr": { "status": "created", "url": "https://github.com/example/sample/pull/12", "number": 12 },
        }))
        .unwrap();
        let summary = Summary::of(&result);
        assert_eq!(summary.branch.as_deref(), Some("feat/add-a"));
        assert_eq!(summary.commit, None);
        assert_eq!(summary.pushed_to, None);
        assert_eq!(
            summary.pull_request,
            Some(CreatedPullRequest {
                number: Some(12),
                url: "https://github.com/example/sample/pull/12".into(),
                created: true,
            })
        );
        let nothing: RunStackedActionResult = serde_json::from_value(serde_json::json!({
            "branch": { "status": "skipped_not_requested" },
            "commit": { "status": "skipped_not_requested" },
            "push": { "status": "skipped_up_to_date" },
            "pr": { "status": "skipped_not_requested" },
        }))
        .unwrap();
        assert!(Summary::of(&nothing).is_empty());
    }

    #[test]
    fn only_the_running_actions_steps_count_and_its_report_stays_in_its_folder() {
        let failed = |id: &str| ActionProgressEvent::ActionFailed {
            action_id: id.into(),
            message: "Hook failed".into(),
        };
        let mut runs = Runs::default();
        assert_eq!(runs.follow(failed("one")), None);

        runs.start("one".into(), "/project".into());
        assert_eq!(runs.follow(failed("other")), None);
        assert_eq!(runs.stream_ended("other", None), None);
        assert!(runs.progress("/project").is_some());
        assert!(runs.progress("/worktree").is_none());

        // The step it was at says where it failed.
        let committing = ActionProgressEvent::PhaseStarted {
            action_id: "one".into(),
            phase: ActionPhase::Commit,
        };
        assert_eq!(runs.follow(committing), None);
        assert_eq!(
            runs.follow(failed("one")),
            Some(Err(Failed {
                phase: Some(ActionPhase::Commit),
                reason: "Hook failed".into(),
            }))
        );
        assert!(!runs.is_running());

        // A stream that ended without saying how leaves an empty report.
        runs.start("two".into(), "/project".into());
        assert_eq!(runs.stream_ended("two", None), Some(Ok(())));
        assert_eq!(runs.report("/project"), Some(&Summary::default()));
        assert_eq!(runs.report("/worktree"), None);

        // Another action takes its place.
        runs.start("three".into(), "/worktree".into());
        assert_eq!(runs.report("/project"), None);
    }
}
