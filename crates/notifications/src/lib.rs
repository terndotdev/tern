//! Which thread changes tell the user that a run ended or needs them, and
//! which changes in workflow runs ([`workflows`]) and in the workers of a
//! coordinator ([`coordination`]) do.
//!
//! The threads' are ported from `createThreadNotificationGate` in
//! `upstream/apps/web/src/components/ThreadNotificationCoordinator.logic.ts`
//! and from how `ThreadNotificationCoordinator.tsx` reads each thread. The
//! shell tern holds has no guest requests and does not say which runs a wake
//! started, so those cases are left out.
//!
//! A run that ends but leaves work the thread waits on finished nothing yet, so
//! its completion is held back. The run that work wakes tells in its place, or
//! the held one does when the work ends without waking any.

pub mod badge;
pub mod coordination;
pub mod mode;
pub mod mutes;
pub mod present;
pub mod workflows;

use std::collections::{HashMap, HashSet};

use jiff::{SignedDuration, Timestamp};
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use tern_core::shell::is_snoozed;
use tern_core::{Shell, is_settled, is_usage_limited, waits_on_background_work};

use workflows::Need;

/// How long a completion stays held back once the work the thread waited on
/// ended. The run that work wakes can start a moment later, and tells instead.
///
/// `RELEASED_COMPLETION_GRACE_MS` in
/// `upstream/apps/web/src/components/ThreadNotificationCoordinator.logic.ts`.
const RELEASE_GRACE: SignedDuration = SignedDuration::from_secs(5);

/// What a notification says happened, which picks its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// The latest run completed.
    Completed,
    /// The agent waits for an approval.
    Approval,
    /// The agent asked the user a question.
    Input,
    /// A usage limit stopped the latest run.
    Limited,
    /// The latest run failed.
    Failed,
    /// A workflow run asked the user to decide.
    WorkflowQuestion,
    /// A workflow run is paused until the user resumes it.
    WorkflowPaused,
}

/// What a notification is about, which its click opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum About {
    Thread(ThreadId),
    /// A workflow run, and the one thing it needs that this tells of.
    Run(WorkflowRunId, Need),
}

/// A notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub about: About,
    pub kind: AlertKind,
    /// The thread's title, which upstream shows as the body, or what the
    /// workflow run is about.
    pub body: String,
}

/// What the gate reads of a thread.
#[derive(Debug, Clone, PartialEq)]
struct Observation {
    /// What the thread needs, keyed by the request or the run, while it
    /// needs the user.
    attention: Option<(AlertKind, String)>,
    /// Whether the attention key names a request, which announces once.
    request: bool,
    /// When the latest run completed, if the thread is done with it.
    completed_at: Option<Timestamp>,
    /// When the latest run completed, if the thread waits on work it left.
    held: Option<Timestamp>,
}

impl Observation {
    fn of(thread: &ThreadShell) -> Self {
        let completed = (thread.status == ShellThreadStatus::Completed)
            .then(|| thread.latest_run_completed_at.as_deref()?.parse().ok())
            .flatten();
        let waits = waits_on_background_work(thread);
        let quiet = Self {
            attention: None,
            request: false,
            completed_at: None,
            held: completed.filter(|_| waits),
        };
        if let Some(request) = &thread.pending_runtime_request {
            let kind = if request.kind == "user_input" {
                AlertKind::Input
            } else {
                AlertKind::Approval
            };
            return Self {
                attention: Some((kind, format!("{}:{}", request.kind, request.id.0))),
                request: true,
                ..quiet
            };
        }
        match thread.status {
            ShellThreadStatus::Failed => Self {
                attention: Some((
                    if is_usage_limited(thread) {
                        AlertKind::Limited
                    } else {
                        AlertKind::Failed
                    },
                    format!(
                        "failed:{}",
                        thread
                            .latest_run_completed_at
                            .as_deref()
                            .unwrap_or_default()
                    ),
                )),
                ..quiet
            },
            _ => Self {
                completed_at: completed.filter(|_| !waits),
                ..quiet
            },
        }
    }
}

/// Whether a snooze silences the completion at `completed_at`. A completion
/// that landed during the snooze stays silent when it is read after the wake.
fn snoozed_for(thread: &ThreadShell, completed_at: Option<Timestamp>, now: Timestamp) -> bool {
    if is_snoozed(thread, now) {
        return true;
    }
    let Some(at) = completed_at else {
        return false;
    };
    let snoozed_at = thread
        .snoozed_at
        .as_deref()
        .and_then(|at| at.parse::<Timestamp>().ok());
    if snoozed_at.is_some_and(|snoozed| at < snoozed) {
        return false;
    }
    is_snoozed(thread, at)
}

/// When what an alert about `thread` tells of happened: the request it waits
/// on, or else the end of its latest run.
fn happened_at(thread: &ThreadShell) -> Option<Timestamp> {
    let request = thread.pending_runtime_request.as_ref();
    let at = request
        .map(|request| request.created_at.as_str())
        .or(thread.latest_run_completed_at.as_deref());
    at?.parse().ok()
}

/// Whether the user read or settled `thread` since `at`, in tern or in another
/// client of its server.
fn is_dealt_with(thread: &ThreadShell, at: Timestamp) -> bool {
    let since = |done: Option<&str>| {
        done.and_then(|done| done.parse::<Timestamp>().ok())
            .is_some_and(|done| done >= at)
    };
    let visited = thread.last_visited_at.as_ref().and_then(Option::as_deref);
    since(visited) || (is_settled(thread) && since(thread.settled_at.as_deref()))
}

/// A completion whose wait ended, until it is told.
#[derive(Debug, Clone, Copy)]
struct Release {
    /// When the run completed.
    at: Timestamp,
    /// When it is told, unless a run starts before. `None` while paused.
    due: Option<Timestamp>,
}

/// Remembers what each thread was doing, to tell when it starts needing the
/// user or finishes a run.
#[derive(Debug, Default)]
pub struct Notifier {
    previous: HashMap<ThreadId, Observation>,
    /// The newest completion already announced, or deliberately skipped.
    handled: HashMap<ThreadId, Timestamp>,
    /// The completions that wait out [`RELEASE_GRACE`].
    released: HashMap<ThreadId, Release>,
    /// The requests announced since the thread last stopped needing the user.
    attended: HashMap<ThreadId, HashSet<String>>,
    /// When the latest thing told of each thread happened, until the user
    /// dealt with it.
    told: HashMap<ThreadId, Timestamp>,
}

impl Notifier {
    /// The alerts the shell's latest change raises at `now`. Threads seen
    /// for the first time only set the baseline, so connecting raises none.
    /// [`Self::due`] says when to observe again with no change.
    pub fn observe(&mut self, shell: &Shell, now: Timestamp) -> Vec<Alert> {
        let mut alerts = Vec::new();
        let previous = std::mem::take(&mut self.previous);
        let mut next = HashMap::new();
        // Subagents and side chats tell their parent's view, not the user.
        for thread in shell.threads.iter().filter(|t| t.lineage.is_listed()) {
            let observation = Observation::of(thread);
            let prior = previous.get(&thread.id);
            let snoozed = snoozed_for(thread, observation.completed_at, now);
            if let Some(kind) = self.gate(&thread.id, prior, &observation, snoozed, now) {
                let at = happened_at(thread).unwrap_or(now);
                self.told.insert(thread.id.clone(), at);
                alerts.push(Alert {
                    about: About::Thread(thread.id.clone()),
                    kind,
                    body: thread.title.clone(),
                });
            }
            next.insert(thread.id.clone(), observation);
        }
        // Forget threads that left the shell, archived or deleted.
        self.handled.retain(|id, _| next.contains_key(id));
        self.released.retain(|id, _| next.contains_key(id));
        self.attended.retain(|id, _| next.contains_key(id));
        self.previous = next;
        alerts
    }

    /// The threads it told of that the user has dealt with since, whose alerts
    /// go: they read or settled one, here or on another device, or it left the
    /// shell, archived or deleted. Ask before [`Self::observe`], which can tell
    /// of the same thread anew.
    pub fn dealt_with(&mut self, shell: &Shell) -> Vec<About> {
        let mut dealt_with = Vec::new();
        self.told.retain(|id, at| {
            let thread = shell.threads.iter().find(|thread| &thread.id == id);
            let open = thread.is_some_and(|thread| !is_dealt_with(thread, *at));
            if !open {
                dealt_with.push(About::Thread(id.clone()));
            }
            open
        });
        dealt_with
    }

    /// When the first completion still held back is due.
    pub fn due(&self) -> Option<Timestamp> {
        let released = self.released.values();
        released.filter_map(|release| release.due).min()
    }

    /// Stops the clock of what is held back while the server is out of reach,
    /// since a run may start there unseen. The next change starts it anew.
    pub fn pause(&mut self) {
        for release in self.released.values_mut() {
            release.due = None;
        }
    }

    /// Forgets every thread, as when tern leaves the server.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn gate(
        &mut self,
        id: &ThreadId,
        prior: Option<&Observation>,
        next: &Observation,
        snoozed: bool,
        now: Timestamp,
    ) -> Option<AlertKind> {
        // Anything but staying done with that run ends the hold.
        let released = self.released.remove(id);
        // The first sighting and snoozed threads never announce a completion.
        if prior.is_none() || snoozed {
            self.skip(id, next.completed_at);
        }
        let fresh = self.attend(id, prior, next);
        let prior = prior?;
        if fresh {
            return next.attention.as_ref().map(|(kind, _)| *kind);
        }
        let at = next.completed_at?;
        if self.handled.get(id).is_some_and(|handled| at <= *handled) {
            return None;
        }
        let due = if prior.held == Some(at) {
            Some(now + RELEASE_GRACE)
        } else {
            released
                .filter(|release| release.at == at)
                .map(|release| release.due.unwrap_or(now + RELEASE_GRACE))
        };
        if due.is_some_and(|due| now < due) {
            self.released.insert(id.clone(), Release { at, due });
            return None;
        }
        self.handled.insert(id.clone(), at);
        Some(AlertKind::Completed)
    }

    fn skip(&mut self, id: &ThreadId, at: Option<Timestamp>) {
        if let Some(at) = at
            && self.handled.get(id).is_none_or(|handled| at > *handled)
        {
            self.handled.insert(id.clone(), at);
        }
    }

    /// Whether the thread newly needs the user. A request announces once
    /// while the thread keeps needing the user, even as runs queue behind it.
    fn attend(&mut self, id: &ThreadId, prior: Option<&Observation>, next: &Observation) -> bool {
        let Some((_, key)) = &next.attention else {
            self.attended.remove(id);
            return false;
        };
        if !next.request {
            return prior.and_then(|prior| prior.attention.as_ref()) != next.attention.as_ref();
        }
        self.attended
            .entry(id.clone())
            .or_default()
            .insert(key.clone())
    }
}

#[cfg(test)]
mod tests {
    mod dealt_with;
    mod waits;

    use super::*;
    use tern_protocol::ids::RuntimeRequestId;
    use tern_protocol::shell::PendingRuntimeRequestSummary;

    fn now() -> Timestamp {
        "2026-11-30T06:00:00Z".parse().unwrap()
    }

    fn shell() -> Shell {
        let mut shell = Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        shell.threads.truncate(1);
        let thread = &mut shell.threads[0];
        thread.status = ShellThreadStatus::Running;
        thread.pending_runtime_request = None;
        thread.latest_run_completed_at = None;
        thread.snoozed_at = None;
        thread.snoozed_until = None;
        shell
    }

    fn kinds(alerts: Vec<Alert>) -> Vec<AlertKind> {
        alerts.into_iter().map(|alert| alert.kind).collect()
    }

    fn complete(shell: &mut Shell, at: &str) {
        shell.threads[0].status = ShellThreadStatus::Completed;
        shell.threads[0].latest_run_completed_at = Some(at.into());
    }

    fn ask(shell: &mut Shell, kind: &str, id: &str) {
        shell.threads[0].pending_runtime_request = Some(PendingRuntimeRequestSummary {
            id: RuntimeRequestId(id.into()),
            kind: kind.into(),
            created_at: "2026-11-30T05:00:00Z".into(),
        });
    }

    #[test]
    fn a_run_that_completes_announces_once_with_the_thread_title() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        assert!(notifier.observe(&shell, now()).is_empty());

        complete(&mut shell, "2026-11-30T05:59:00Z");
        let alerts = notifier.observe(&shell, now());
        assert_eq!(
            alerts,
            [Alert {
                about: About::Thread(shell.threads[0].id.clone()),
                kind: AlertKind::Completed,
                body: shell.threads[0].title.clone(),
            }]
        );
        assert!(notifier.observe(&shell, now()).is_empty());

        shell.threads[0].status = ShellThreadStatus::Running;
        notifier.observe(&shell, now());
        complete(&mut shell, "2026-11-30T06:01:00Z");
        assert_eq!(
            kinds(notifier.observe(&shell, now())),
            [AlertKind::Completed]
        );
    }

    #[test]
    fn what_the_first_sighting_shows_is_not_news() {
        let mut shell = shell();
        complete(&mut shell, "2026-11-30T05:59:00Z");
        let mut notifier = Notifier::default();
        assert!(notifier.observe(&shell, now()).is_empty());
        assert!(notifier.observe(&shell, now()).is_empty());

        let mut asking = self::shell();
        ask(&mut asking, "command_approval", "a");
        let mut notifier = Notifier::default();
        assert!(notifier.observe(&asking, now()).is_empty());
        assert!(notifier.observe(&asking, now()).is_empty());
    }

    #[test]
    fn stopped_runs_do_not_announce() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());
        for status in [ShellThreadStatus::Interrupted, ShellThreadStatus::Cancelled] {
            shell.threads[0].status = status;
            shell.threads[0].latest_run_completed_at = Some("2026-11-30T05:59:00Z".into());
            assert!(notifier.observe(&shell, now()).is_empty());
        }
    }

    #[test]
    fn approvals_and_questions_announce_once_per_request() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());

        ask(&mut shell, "command_approval", "a");
        assert_eq!(
            kinds(notifier.observe(&shell, now())),
            [AlertKind::Approval]
        );
        assert!(notifier.observe(&shell, now()).is_empty());

        ask(&mut shell, "user_input", "b");
        assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Input]);
        // Back to a request already announced while still waiting.
        ask(&mut shell, "command_approval", "a");
        assert!(notifier.observe(&shell, now()).is_empty());

        // Once answered, the same request may come back as news.
        shell.threads[0].pending_runtime_request = None;
        notifier.observe(&shell, now());
        ask(&mut shell, "command_approval", "a");
        assert_eq!(
            kinds(notifier.observe(&shell, now())),
            [AlertKind::Approval]
        );
    }

    #[test]
    fn a_failed_run_announces_its_failure_not_a_completion() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());

        shell.threads[0].status = ShellThreadStatus::Failed;
        shell.threads[0].latest_run_completed_at = Some("2026-11-30T05:59:00Z".into());
        assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Failed]);
        assert!(notifier.observe(&shell, now()).is_empty());

        shell.threads[0].latest_run_completed_at = Some("2026-11-30T06:05:00Z".into());
        assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Failed]);
    }

    #[test]
    fn a_usage_limit_announces_as_a_limit_not_a_failure() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());

        shell.threads[0].status = ShellThreadStatus::Failed;
        shell.threads[0].last_error_class = Some("usage_limit".into());
        shell.threads[0].latest_run_completed_at = Some("2026-11-30T05:59:00Z".into());
        assert_eq!(kinds(notifier.observe(&shell, now())), [AlertKind::Limited]);
        assert!(notifier.observe(&shell, now()).is_empty());
    }

    #[test]
    fn a_snoozed_thread_keeps_its_completions_quiet_even_after_it_wakes() {
        let mut shell = shell();
        shell.threads[0].snoozed_at = Some("2026-11-30T05:00:00Z".into());
        shell.threads[0].snoozed_until = Some("2026-11-30T06:30:00Z".into());
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());

        complete(&mut shell, "2026-11-30T05:59:00Z");
        assert!(notifier.observe(&shell, now()).is_empty());

        // Read only after the wake, it still landed during the snooze.
        shell.threads[0].status = ShellThreadStatus::Running;
        notifier.observe(&shell, now());
        complete(&mut shell, "2026-11-30T06:10:00Z");
        let after_wake: Timestamp = "2026-11-30T07:00:00Z".parse().unwrap();
        assert!(notifier.observe(&shell, after_wake).is_empty());

        // A completion after the wake is news again.
        shell.threads[0].status = ShellThreadStatus::Running;
        notifier.observe(&shell, after_wake);
        complete(&mut shell, "2026-11-30T06:45:00Z");
        assert_eq!(
            kinds(notifier.observe(&shell, after_wake)),
            [AlertKind::Completed]
        );
    }

    #[test]
    fn a_snoozed_thread_still_says_when_it_needs_the_user() {
        let mut shell = shell();
        shell.threads[0].snoozed_at = Some("2026-11-30T05:00:00Z".into());
        shell.threads[0].snoozed_until = Some("2026-11-30T09:00:00Z".into());
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());

        ask(&mut shell, "command_approval", "a");
        assert_eq!(
            kinds(notifier.observe(&shell, now())),
            [AlertKind::Approval]
        );
    }

    #[test]
    fn subagents_and_side_chats_do_not_announce() {
        let mut shell = shell();
        shell.threads[0].lineage.relationship_to_parent =
            Some(tern_protocol::shell::RelationshipToParent::Subagent);
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());
        complete(&mut shell, "2026-11-30T05:59:00Z");
        assert!(notifier.observe(&shell, now()).is_empty());
    }

    #[test]
    fn a_thread_that_comes_back_starts_fresh() {
        let mut shell = shell();
        let mut notifier = Notifier::default();
        notifier.observe(&shell, now());
        let thread = shell.threads.remove(0);
        notifier.observe(&shell, now());

        let mut back = thread;
        back.status = ShellThreadStatus::Completed;
        back.latest_run_completed_at = Some("2026-11-30T05:59:00Z".into());
        shell.threads.push(back);
        assert!(notifier.observe(&shell, now()).is_empty());
    }
}
