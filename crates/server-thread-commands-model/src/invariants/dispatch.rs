//! Invariants for `threads::dispatch`: a command id answers again only what its own thread's
//! receipt recorded, a refusal is recorded unless own mode may still apply it or the command could
//! not be decided, the answer names the last message that says why, a client's command is the
//! user's, only a command that stored nothing gives its uploads up, a fresh message joins no run,
//! only what ends or releases a run starts the queue, and a project's delete stops at a thread
//! that refuses it.

use serde_json::{Value, json};

use super::{CASES, Draw, limit, within, writable};
use crate::threads::dispatch::{
    CascadeRefusal, Cause, Claims, FollowUp, Named, Outcome, QueueStart, Receipt, Refused,
    SteerAsk, above_limit, child_deletion, child_refused, child_replayed, claims, deletes_child,
    dispatch_error, failed_error, follow_up, imports_transcript, interrupted,
    may_answer_as_message, message_steer, not_applied_error, reads_live_sessions, refused, replay,
    restart_continuation, side_chat_command, side_chat_prefix, with_client_provenance,
};
use crate::threads::plan::Refusal;

const COMMANDS: &[&str] = &[
    "thread.archive",
    "thread.auto-settle",
    "thread.create",
    "thread.delete",
    "thread.fork",
    "thread.mark-unread",
    "thread.pin",
    "thread.settle",
    "thread.stop",
    "thread.unarchive",
    "thread.visit",
    "message.dispatch",
    "queue.resume",
    "queued-run.cancel",
    "queued-run.start",
    "run.interrupt",
    "runtime-request.respond",
    "subagent.stop",
];
const THREADS: &[&str] = &["t1", "t2"];
const GENERIC: &str = "Failed to dispatch orchestration V2 command";

fn receipt(draw: &mut Draw) -> Receipt {
    let accepted = draw.below(2) == 0;
    Receipt {
        thread_id: (*draw.pick(THREADS)).to_owned(),
        command_type: (*draw.pick(COMMANDS)).to_owned(),
        result_sequence: draw.below(1_000) as i64,
        status: if accepted { "accepted" } else { "rejected" }.to_owned(),
        error: (!accepted && draw.below(3) > 0).then(|| "Thread t1 is archived.".to_owned()),
    }
}

fn refusal(draw: &mut Draw) -> Refusal {
    match draw.below(5) {
        0 => Refusal::NotApplied("a thing".into()),
        1 => Refusal::Dispatch("Why.".into()),
        2 => Refusal::Missing,
        3 => Refusal::Failed {
            name: "SomeError",
            message: "It failed.".into(),
        },
        _ => Refusal::Caused {
            name: "OtherError",
            message: "It was caused.".into(),
            cause: json!({ "message": "Below." }),
        },
    }
}

#[test]
fn invariant_a_command_id_answers_again_only_its_own_threads_receipt() {
    let mut draw = Draw::new(0xD15B_0001);
    for _ in 0..CASES {
        let receipt = receipt(&mut draw);
        let command = Named {
            command_id: "c1",
            command_type: draw.pick(COMMANDS),
            thread_id: draw.pick(THREADS),
        };
        let rejected = receipt.status == "rejected";
        assert_eq!(receipt.accepted(), !rejected);
        match replay(command, &receipt) {
            Ok(sequence) => {
                assert!(!rejected && receipt.thread_id == command.thread_id);
                assert_eq!(sequence, receipt.result_sequence);
            }
            // A rejected receipt says so whichever thread it names.
            Err(cause) if rejected => {
                assert_eq!(cause.name, "OrchestratorCommandPreviouslyRejectedError");
                let why = receipt.error.as_deref().unwrap_or("Previously rejected.");
                assert_eq!(
                    cause.message,
                    format!("Command c1 was previously rejected: {why}")
                );
            }
            Err(cause) => {
                assert_ne!(receipt.thread_id, command.thread_id);
                assert_eq!(cause.name, "OrchestratorCommandIdConflictError");
                assert_eq!(
                    cause.message,
                    format!(
                        "Command c1 was already handled for thread {} and cannot be replayed for {}.",
                        receipt.thread_id, command.thread_id
                    )
                );
            }
        }
        assert_eq!(
            Outcome::from(replay(command, &receipt)),
            match replay(command, &receipt) {
                Ok(sequence) => Outcome::Accepted(sequence),
                Err(cause) => Outcome::Failed(cause),
            }
        );
        let (sequence, error) = (receipt.result_sequence, receipt.error.clone());
        assert_eq!(
            receipt.outcome(),
            if rejected {
                Err(error.unwrap_or_default())
            } else {
                Ok(sequence)
            }
        );
    }
}

#[test]
fn invariant_a_refusal_is_recorded_unless_the_command_may_be_decided_again() {
    let mut draw = Draw::new(0xD15B_0002);
    for _ in 0..CASES {
        let refusal = refusal(&mut draw);
        let command = Named {
            command_id: "c1",
            command_type: draw.pick(COMMANDS),
            thread_id: "t1",
        };
        let kind = command.command_type;
        let unrecorded = match &refusal {
            Refusal::Missing => kind == "message.dispatch",
            Refusal::Failed { .. } => kind == "run.interrupt",
            _ => false,
        };
        let expected = match &refusal {
            Refusal::NotApplied(what) => {
                assert_eq!(
                    refused(command, refusal.clone()),
                    Refused::NotApplied(what.clone())
                );
                continue;
            }
            Refusal::Dispatch(why) => Cause {
                name: "OrchestratorDispatchError",
                message: format!("Failed to dispatch orchestration command {kind} (c1)."),
                cause: Some(json!(why)),
            },
            Refusal::Missing => Cause::missing("t1"),
            Refusal::Failed { name, message } => Cause {
                name,
                message: message.clone(),
                cause: None,
            },
            Refusal::Caused {
                name,
                message,
                cause,
            } => Cause {
                name,
                message: message.clone(),
                cause: Some(cause.clone()),
            },
        };
        assert_eq!(
            refused(command, refusal),
            if unrecorded {
                Refused::Unrecorded(expected)
            } else {
                Refused::Recorded(expected)
            }
        );
    }
}

#[test]
fn invariant_the_answer_names_the_last_message_that_says_why() {
    const MESSAGES: &[&str] = &[
        GENERIC,
        "Failed to dispatch orchestration command thread.pin (c1).",
        "Provider adapter failed while dispatching orchestration command thread.pin.",
        "  ",
        " Thread t is archived. ",
        "The provider is offline.",
        "Try again later.",
    ];
    let says_why = |message: &str| MESSAGES[4..].contains(&message);
    let mut draw = Draw::new(0xD15B_0003);
    for _ in 0..CASES {
        // The messages from the outermost error to its innermost cause, which may be plain text.
        let messages: Vec<&str> = (0..1 + draw.below(5))
            .map(|_| *draw.pick(MESSAGES))
            .collect();
        let mut cause: Option<Value> = None;
        for (depth, message) in messages.iter().enumerate().rev() {
            cause = Some(match cause {
                None if depth > 0 && draw.below(2) == 0 => json!(message),
                None => json!({ "message": message }),
                Some(cause) => json!({ "message": message, "cause": cause }),
            });
        }
        let cause = cause.expect("at least one message");
        // A message said again counts where it was first said.
        let mut said: Vec<&str> = Vec::new();
        for message in messages.iter().filter(|message| says_why(message)) {
            if !said.contains(&message.trim()) {
                said.push(message.trim());
            }
        }
        let error = dispatch_error("c1", "thread.pin", &cause);
        assert_eq!(error["_tag"], "OrchestrationV2DispatchCommandError");
        assert_eq!(error["commandId"], "c1");
        assert_eq!(error["commandType"], "thread.pin");
        assert_eq!(error["cause"], cause);
        match said.last() {
            Some(why) => {
                assert_eq!(error["message"], *why, "{cause}");
                assert_eq!(error["detail"], *why, "{cause}");
            }
            None => {
                assert_eq!(error["message"], GENERIC, "{cause}");
                assert!(error.get("detail").is_none(), "{cause}");
            }
        }
    }
    let missing = dispatch_error("c1", "thread.pin", &Cause::missing("t").to_json());
    assert_eq!(
        missing["detail"],
        "No orchestration projection exists for thread t."
    );
    let failed = failed_error("c1", "thread.pin", "Thread t is archived.".into());
    assert_eq!(failed["message"], "Thread t is archived.");
    assert_eq!(
        failed["cause"],
        json!({
            "name": "OrchestratorDispatchError",
            "message": "Failed to dispatch orchestration command thread.pin (c1).",
            "cause": "Thread t is archived.",
        })
    );
    assert_eq!(
        not_applied_error("c1", "thread.pin", "pins")["detail"],
        "tern-server does not apply pins yet."
    );
}

#[test]
fn invariant_a_clients_command_is_the_users() {
    const TYPES: &[(&str, bool)] = &[
        ("thread.create", true),
        ("message.dispatch", true),
        ("thread.fork", true),
        ("thread.merge_back", true),
        ("delegated_task.request", true),
        ("subagent.start", true),
        ("thread.pin", false),
        ("run.interrupt", false),
    ];
    const SERVER_KEYS: &[&str] = &[
        "linkOrigin",
        "delegatedFrom",
        "initialMessage",
        "workflowRun",
    ];
    let mut draw = Draw::new(0xD15B_0004);
    for _ in 0..CASES {
        let (kind, creates) = *draw.pick(TYPES);
        let mut input = json!({ "type": kind, "text": "hi" });
        if draw.below(2) == 0 {
            input["createdBy"] = json!("agent");
        }
        if draw.below(2) == 0 {
            input["creationSource"] = json!("mobile");
        }
        for key in SERVER_KEYS {
            if draw.below(2) == 0 {
                input[*key] = json!({ "x": 1 });
            }
        }
        let sent = with_client_provenance(&input);
        if !creates {
            assert_eq!(sent, input);
            continue;
        }
        assert_eq!(sent["createdBy"], "user");
        let source = input.get("creationSource").cloned();
        assert_eq!(sent["creationSource"], source.unwrap_or(json!("web")));
        for key in SERVER_KEYS {
            let kept = (kind != "thread.create").then(|| input.get(*key)).flatten();
            assert_eq!(sent.get(*key), kept, "{input}");
        }
        assert_eq!(sent["text"], "hi");
    }
    assert_eq!(with_client_provenance(&json!("text")), json!("text"));
}

#[test]
fn invariant_only_a_message_that_names_a_run_continues_it() {
    let mut draw = Draw::new(0xD15B_0005);
    for _ in 0..CASES {
        let mut input = json!({ "type": *draw.pick(COMMANDS), "text": "hi" });
        if draw.below(2) == 0 {
            input["notification"] = json!({ "summary": "s" });
        }
        let source = match draw.below(3) {
            0 => None,
            1 => Some(json!(null)),
            _ => Some(json!("r1")),
        };
        if let Some(source) = &source {
            input["restartContinuationOfRunId"] = source.clone();
        }
        let continues = input["type"] == "message.dispatch" && source == Some(json!("r1"));
        let continuation = restart_continuation(&input);
        assert_eq!(continuation.is_some(), continues, "{input}");
        if let Some((run, message)) = continuation {
            assert_eq!(run, "r1");
            assert_eq!(message, json!({ "type": "message.dispatch", "text": "hi" }));
        }
    }
}

#[test]
fn invariant_a_command_never_runs_on_a_thread_above_its_callers_modes() {
    let mut draw = Draw::new(0xD15B_0006);
    for _ in 0..CASES {
        let thread = writable(&mut draw);
        let limit = limit(&mut draw);
        let allowed = within(
            &limit,
            thread.text("runtimeMode"),
            thread.text("interactionMode"),
        );
        let cause = above_limit(&limit, "t1", &thread);
        assert_eq!(cause.is_none(), allowed, "{limit:?} {thread:?}");
        if let Some(cause) = cause {
            assert_eq!(cause.name, "OrchestratorThreadAboveModeLimitError");
            assert!(cause.cause.is_some());
        }
    }
}

#[test]
fn invariant_uploads_go_only_when_nothing_stored_them() {
    let failed = |name: &'static str| {
        Outcome::Failed(Cause {
            name,
            message: "Why.".into(),
            cause: None,
        })
    };
    assert_eq!(claims(Some(&Outcome::Accepted(4))), Claims::ReleaseUnused);
    // A failure that may follow a commit.
    assert_eq!(
        claims(Some(&failed("OrchestratorDispatchError"))),
        Claims::Keep
    );
    for outcome in [
        failed("OrchestratorProjectionError"),
        failed("OrchestratorCommandPreviouslyRejectedError"),
        Outcome::NotApplied("a thing".into()),
        Outcome::InterruptUnchanged {
            run_id: None,
            status: "no_active_run".into(),
        },
    ] {
        assert_eq!(claims(Some(&outcome)), Claims::Release, "{outcome:?}");
    }
    assert_eq!(claims(None), Claims::Release);
}

#[test]
fn invariant_a_fresh_message_joins_no_run_and_an_intent_joins_the_active_one() {
    for intent in [false, true] {
        for target in [None, Some("r1")] {
            assert_eq!(message_steer(intent, true, target), None);
            let asked = message_steer(intent, false, target);
            let expected = if intent {
                Some(SteerAsk::default())
            } else {
                target.map(|_| SteerAsk {
                    target: Some("r1"),
                    queued: None,
                })
            };
            assert_eq!(asked, expected);
        }
    }
    for decision in [None, Some("accept"), Some("decline"), Some("cancel")] {
        let turned_down = matches!(decision, Some("decline" | "cancel"));
        assert_eq!(may_answer_as_message(decision, true), !turned_down);
        assert!(!may_answer_as_message(decision, false));
    }
}

#[test]
fn invariant_only_a_command_that_ends_or_releases_a_run_starts_the_queue() {
    let mut draw = Draw::new(0xD15B_0007);
    for _ in 0..CASES {
        let kind = *draw.pick(COMMANDS);
        let started = (kind == "queued-run.start").then_some("r1");
        let answer = draw.below(2) == 0;
        let queue = match kind {
            "runtime-request.respond" => answer.then_some(QueueStart::RunEnded),
            "queued-run.start" => Some(QueueStart::Next(Some("r1".into()))),
            "queue.resume" | "queued-run.cancel" | "thread.stop" | "run.interrupt" => {
                Some(QueueStart::Next(None))
            }
            _ => None,
        };
        assert_eq!(
            follow_up(kind, started, answer),
            FollowUp {
                queue,
                // An automatic settlement runs its script by itself.
                settled: kind == "thread.settle",
                side_chats: ["thread.delete", "thread.archive", "thread.unarchive"].contains(&kind),
            },
            "{kind}"
        );
        assert_eq!(
            imports_transcript(kind),
            !["thread.visit", "thread.mark-unread"].contains(&kind)
        );
        assert_eq!(
            reads_live_sessions(kind),
            ["thread.stop", "run.interrupt"].contains(&kind)
        );
    }
}

#[test]
fn invariant_an_interruption_names_its_run_or_says_none_was_active() {
    for stop in [false, true] {
        assert_eq!(
            interrupted("t1", stop, Some("r1")),
            Some(json!({ "threadId": "t1", "runId": "r1", "status": "interrupt_requested" }))
        );
    }
    assert_eq!(
        interrupted("t1", true, None),
        Some(json!({ "threadId": "t1", "runId": null, "status": "no_active_run" }))
    );
    assert_eq!(interrupted("t1", false, None), None);
}

#[test]
fn invariant_a_projects_delete_stops_at_a_thread_that_refuses_it() {
    let mut draw = Draw::new(0xD15B_0008);
    for _ in 0..CASES {
        let mut thread = writable(&mut draw);
        thread.set("projectId", json!(*draw.pick(&["p1", "p2"])));
        if draw.below(2) == 0 {
            thread.set("deletedAt", json!("2026-12-02T07:59:00.000Z"));
        }
        assert_eq!(
            deletes_child(&thread, "p1"),
            !thread.deleted() && thread.text("projectId") == Some("p1")
        );

        // Only a thread already gone lets the delete go on.
        let refusal = refusal(&mut draw);
        let expected = match &refusal {
            Refusal::Missing => None,
            Refusal::NotApplied(what) => Some(CascadeRefusal::NotApplied(what.clone())),
            Refusal::Dispatch(message)
            | Refusal::Failed { message, .. }
            | Refusal::Caused { message, .. } => Some(CascadeRefusal::Failed(message.clone())),
        };
        assert_eq!(child_refused(refusal), expected);

        let recorded = (draw.below(4) > 0).then(|| receipt(&mut draw));
        let expected = match &recorded {
            Some(receipt) if receipt.thread_id == "t1" && receipt.accepted() => Ok(()),
            Some(receipt) if receipt.thread_id == "t1" => Err(CascadeRefusal::Failed(
                receipt
                    .error
                    .clone()
                    .unwrap_or_else(|| "Thread deletion was previously rejected.".into()),
            )),
            _ => Err(CascadeRefusal::Failed(
                "The thread deletion command ID belongs to a different command.".into(),
            )),
        };
        assert_eq!(child_replayed(recorded, "t1"), expected);
    }
}

#[test]
fn invariant_derived_commands_are_named_for_their_command_and_thread() {
    assert_eq!(child_deletion("c1", "t1"), "c1:delete-thread:t1");
    assert_eq!(side_chat_command("c1", "t1"), "c1:side-chat:t1");
    // The effects of a command's side chats are found by the start of their ids.
    assert!(side_chat_command("c1", "t1").starts_with(&side_chat_prefix("c1")));
    assert!(!side_chat_command("c12", "t1").starts_with(&side_chat_prefix("c1")));
}
