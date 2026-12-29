//! The agent's own state on a pull request's or an issue's row: whether a
//! linked thread runs, waits on the user, hit a usage limit or failed. GitHub
//! already shows where a pull request waits (its checks, its review, a
//! merge) and when it is done, so a row names only what GitHub cannot know.
//! The rules are in `docs/ui.md` ("Pull Requests and Issues pages").

use std::collections::HashSet;

use tern_core::is_settled;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

/// Where a linked thread's agent stands, in the order a row picks among
/// several: what needs the user first, then what is at work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentState {
    /// An approval or a question waits on the user.
    NeedsInput,
    /// The run failed for a reason other than a usage limit.
    Failed,
    /// The run stopped on a usage limit.
    UsageLimit,
    /// A run is under way or about to start.
    Working,
}

impl AgentState {
    /// Where `thread`'s agent stands on its own, whatever its pull request
    /// says. `None` when no run waits, goes or failed: the thread is idle or
    /// done, which GitHub's own marks already say for the row.
    pub fn of(thread: &ThreadShell) -> Option<Self> {
        if thread.pending_runtime_request.is_some() {
            return Some(Self::NeedsInput);
        }
        if thread.status.is_live() {
            return Some(Self::Working);
        }
        if thread.status == ShellThreadStatus::Failed {
            return Some(
                if thread.last_error_class.as_deref() == Some("usage_limit") {
                    Self::UsageLimit
                } else {
                    Self::Failed
                },
            );
        }
        None
    }
}

/// The state a row shows for `threads`, the threads linked to it: the one
/// that most needs the user (needs input, then failed, then a usage limit,
/// then working). A thread settled or deleted has nothing to ask of the user
/// here and is passed over, and so is one kept out of the sidebar (a
/// subagent's, a side chat), which works for a thread that marks the row
/// itself. No thread stands for that of a workflow's step, so it counts while
/// it is among `steps`, those of the runs that go on. `None` when no thread is
/// in an agent state.
pub fn pressing<'a>(
    threads: impl IntoIterator<Item = &'a ThreadShell>,
    steps: &HashSet<ThreadId>,
) -> Option<AgentState> {
    threads
        .into_iter()
        .filter(|thread| {
            (thread.lineage.is_listed() || steps.contains(&thread.id))
                && thread.archived_at.is_none()
                && thread.deleted_at.is_none()
                && !is_settled(thread)
        })
        .filter_map(AgentState::of)
        .min()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tern_protocol::ids::ThreadId;

    use super::*;

    const AT: &str = "2026-12-01T00:00:00.000Z";

    /// A thread as the server sends it, with `extra`'s fields over the base.
    fn thread(id: &str, extra: Value) -> ThreadShell {
        let mut base = json!({
            "id": id, "projectId": "tern", "title": id,
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": "idle",
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": AT, "updatedAt": AT, "archivedAt": null, "deletedAt": null,
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            base.extend(extra);
        }
        serde_json::from_value(base).expect("a thread as the server sends it")
    }

    /// The steps of no run.
    fn none() -> HashSet<ThreadId> {
        HashSet::new()
    }

    fn request(kind: &str) -> Value {
        json!({"id": "r", "kind": kind, "createdAt": AT})
    }

    /// Every way a thread can stand, each with the state it shows on its own.
    fn every_thread() -> Vec<(ThreadShell, Option<AgentState>)> {
        let mut all = vec![
            (
                thread(
                    "asks",
                    json!({"status": "running", "pendingRuntimeRequest": request("command")}),
                ),
                Some(AgentState::NeedsInput),
            ),
            (
                thread(
                    "question",
                    json!({"status": "waiting", "pendingRuntimeRequest": request("user_input")}),
                ),
                Some(AgentState::NeedsInput),
            ),
            (
                thread(
                    "failed",
                    json!({"status": "failed", "lastErrorClass": "provider_error"}),
                ),
                Some(AgentState::Failed),
            ),
            (
                thread("failed-plain", json!({"status": "failed"})),
                Some(AgentState::Failed),
            ),
            (
                thread(
                    "limit",
                    json!({"status": "failed", "lastErrorClass": "usage_limit"}),
                ),
                Some(AgentState::UsageLimit),
            ),
        ];
        for status in ["queued", "preparing", "starting", "running", "waiting"] {
            all.push((
                thread(status, json!({"status": status})),
                Some(AgentState::Working),
            ));
        }
        for status in ["idle", "completed", "interrupted", "cancelled"] {
            all.push((
                thread(
                    status,
                    json!({"status": status, "latestRunCompletedAt": AT}),
                ),
                None,
            ));
        }
        all
    }

    #[test]
    fn invariant_a_thread_shows_only_the_agents_own_state() {
        for (thread, expected) in every_thread() {
            assert_eq!(AgentState::of(&thread), expected, "{}", thread.id.0);
        }
        // A finished run says nothing, even with an open pull request whose
        // checks failed: GitHub's checks mark already says so on the row.
        let link = json!({
            "host": "github.com", "repository": "terndotdev/tern", "number": 640,
            "url": "https://github.com/terndotdev/tern/pull/640", "source": "agent",
            "linkedAt": AT,
            "snapshot": {
                "state": "open", "checksState": "failing", "title": "t",
                "headBranch": "a", "baseBranch": "main", "isDraft": false, "updatedAt": AT,
            },
        });
        let done = thread(
            "done",
            json!({"status": "completed", "pullRequests": [link]}),
        );
        assert_eq!(AgentState::of(&done), None);
    }

    #[test]
    fn invariant_a_row_shows_the_state_that_most_needs_the_user() {
        let all = every_thread();
        // Every pair, in both orders, picks the smaller state, and a row
        // with no state in it shows none.
        for (a, a_state) in &all {
            for (b, b_state) in &all {
                let expected = match (a_state, b_state) {
                    (Some(x), Some(y)) => Some(*x.min(y)),
                    (x, y) => x.or(*y),
                };
                assert_eq!(
                    pressing([a, b], &none()),
                    expected,
                    "{} and {}",
                    a.id.0,
                    b.id.0
                );
                assert_eq!(
                    pressing([b, a], &none()),
                    expected,
                    "{} and {}",
                    b.id.0,
                    a.id.0
                );
            }
        }
        assert_eq!(pressing([], &none()), None);
        let pick = |ids: &[&str]| {
            let threads: Vec<&ThreadShell> = ids
                .iter()
                .map(|id| {
                    &all.iter()
                        .find(|(thread, _)| thread.id == ThreadId((*id).into()))
                        .expect("a thread of every_thread")
                        .0
                })
                .collect();
            pressing(threads, &none())
        };
        assert_eq!(
            pick(&["running", "limit", "failed", "asks"]),
            Some(AgentState::NeedsInput)
        );
        assert_eq!(
            pick(&["running", "limit", "failed"]),
            Some(AgentState::Failed)
        );
        assert_eq!(pick(&["running", "limit"]), Some(AgentState::UsageLimit));
        assert_eq!(pick(&["completed", "running"]), Some(AgentState::Working));
        assert_eq!(pick(&["completed", "idle"]), None);
    }

    #[test]
    fn invariant_a_thread_the_user_put_away_never_marks_a_row() {
        let asks = request("command");
        for put_away in [
            json!({"settledOverride": "settled"}),
            json!({"archivedAt": AT}),
            json!({"deletedAt": AT}),
            json!({"lineage": {"relationshipToParent": "subagent"}}),
            json!({"lineage": {"relationshipToParent": "fork", "sideChat": true}}),
        ] {
            let mut extra = json!({"status": "running", "pendingRuntimeRequest": asks});
            if let (Value::Object(extra), Value::Object(put_away)) = (&mut extra, put_away.clone())
            {
                extra.extend(put_away);
            }
            let away = thread("away", extra);
            assert_eq!(pressing([&away], &none()), None, "{put_away}");
            let working = thread("working", json!({"status": "running"}));
            assert_eq!(
                pressing([&away, &working], &none()),
                Some(AgentState::Working),
                "{put_away}"
            );
        }
    }

    #[test]
    fn invariant_a_steps_thread_marks_a_row_as_another_does_while_its_run_goes_on() {
        let lineage = json!({"relationshipToParent": null, "workflowStep": true});
        for (thread, expected) in every_thread() {
            let mut step = thread.clone();
            step.lineage = serde_json::from_value(lineage.clone()).unwrap();
            let steps = HashSet::from([step.id.clone()]);
            assert_eq!(pressing([&step], &steps), expected, "{}", step.id.0);
            // Nobody can settle it once its run has ended.
            assert_eq!(pressing([&step], &none()), None, "{}", step.id.0);

            // What works for the step leaves the row to it.
            for lineage in [
                json!({"parentThreadId": step.id, "relationshipToParent": "subagent"}),
                json!({"parentThreadId": step.id, "relationshipToParent": "fork", "sideChat": true}),
            ] {
                let mut helper = thread.clone();
                helper.id = ThreadId("helper".into());
                helper.lineage = serde_json::from_value(lineage).unwrap();
                assert_eq!(pressing([&helper], &steps), None, "{}", step.id.0);
            }
        }
    }

    #[test]
    fn a_row_takes_its_state_from_the_threads_its_detail_links() {
        use crate::links::{issue_threads, pull_request_threads};
        use crate::testing;
        let threads = testing::threads();
        let pulls = testing::pull_requests();
        let pull = |number: u64| {
            let entry = pulls
                .entries
                .iter()
                .find(|entry| entry.number == number)
                .expect("a fake pull request");
            pressing(pull_request_threads(entry, &threads), &none())
        };
        // 640 has a running thread linked and one on its branch waiting on
        // an approval; the archived one's approval does not count.
        assert_eq!(pull(640), Some(AgentState::NeedsInput));
        assert_eq!(pull(633), Some(AgentState::Working));
        assert_eq!(pull(612), Some(AgentState::Failed));
        assert_eq!(pull(41), None);
        let issues = testing::issues();
        let issue = |key: &str, closing: &[tern_protocol::issue_list::IssueLinkedPullRequest]| {
            let entry = issues
                .entries
                .iter()
                .find(|entry| entry.key == key)
                .expect("a fake issue");
            pressing(issue_threads(entry, closing, &threads), &none())
        };
        assert_eq!(issue("636", &[]), Some(AgentState::UsageLimit));
        assert_eq!(issue("620", &[]), Some(AgentState::Failed));
        // Its running thread names it nowhere and has only its link.
        assert_eq!(issue("7", &[]), Some(AgentState::Working));
        // A finished thread on the issue leaves its row unmarked.
        assert_eq!(issue("590", &[]), None);
        // Once the detail says pull request 640 closes 636, its running
        // thread joins, and the usage limit still needs the user more.
        let closing = testing::issue_detail("636")
            .expect("a fake detail")
            .linked_pull_requests;
        assert_eq!(issue("636", &closing), Some(AgentState::UsageLimit));
    }
}
