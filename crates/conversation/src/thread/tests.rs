use super::*;
use serde_json::json;
use tern_protocol::rpc::{ServerMessage, decode_frame};
use tern_protocol::thread::TurnItemStatus;
use tern_protocol::thread::{ProviderCapabilities, ProviderThread, ProviderTurn, TurnCapabilities};
use tern_protocol::thread::{ThreadEvent, ThreadHistoryPage};

/// The frames `tern-protocol` records from an upstream server: a thread
/// that takes one message and answers with a turn that waits for an
/// approval. It holds three snapshots: of the empty thread, of the thread
/// while the approval waits, and of the thread after the turn.
fn recorded_items() -> Vec<ThreadStreamItem> {
    include_str!("../../../protocol/tests/fixtures/thread-stream.jsonl")
        .lines()
        .flat_map(|frame| decode_frame(frame).unwrap())
        .flat_map(|message| match message {
            ServerMessage::Chunk { values, .. } => values,
            other => panic!("expected only chunks, got {other:?}"),
        })
        .map(|value| serde_json::from_value(value).unwrap())
        .collect()
}

/// The thread after every recorded item.
fn recorded_thread() -> Thread {
    let mut thread = Thread::default();
    for item in recorded_items() {
        thread.apply(item);
    }
    thread
}

fn projection(thread: &Thread) -> &ThreadProjection {
    thread.projection.as_ref().unwrap()
}

fn texts(thread: &Thread) -> Vec<(Author, &str)> {
    thread
        .messages()
        .map(|message| {
            (
                message.author,
                message.text.split('\n').next().unwrap_or_default(),
            )
        })
        .collect()
}

fn event(thread: &Thread, sequence: u64, change: ThreadChange) -> ThreadStreamItem {
    ThreadStreamItem::Event {
        sequence,
        event: Box::new(ThreadEvent {
            thread_id: projection(thread).thread.id.clone(),
            change,
        }),
    }
}

/// The user's message and the run it started.
fn first_message(thread: &Thread) -> (TurnItem, Run) {
    let item = projection(thread).turn_items[0].clone();
    assert!(matches!(item.content, TurnItemContent::UserMessage { .. }));
    let run = projection(thread).runs[0].clone();
    assert_eq!(item.run_id.as_ref(), Some(&run.id));
    (item, run)
}

#[test]
fn following_the_events_reaches_the_servers_next_snapshot() {
    let mut thread = Thread::default();
    let mut compared = 0;
    for item in recorded_items() {
        if let (ThreadStreamItem::Snapshot { projection, .. }, Some(followed)) =
            (&item, &thread.projection)
        {
            assert_eq!(followed, &**projection);
            compared += 1;
        }
        thread.apply(item);
    }
    assert_eq!(compared, 2);
    assert!(thread.synchronized);
}

fn provider_turn_update(
    thread: &mut Thread,
    id: &str,
    status: &str,
    usage: Option<serde_json::Value>,
) {
    let projection = projection(thread);
    let mut payload = json!({
        "id": id,
        "providerThreadId": projection.thread.active_provider_thread_id,
        "status": status,
    });
    if let Some(usage) = usage {
        payload["tokenUsage"] = usage;
    }
    let item = serde_json::from_value(json!({
        "kind": "event",
        "sequence": thread.sequence + 1,
        "event": {
            "threadId": projection.thread.id,
            "type": "provider-turn.updated",
            "payload": payload,
        },
    }))
    .unwrap();
    assert!(thread.apply(item));
}

#[test]
fn context_usage_survives_turn_completion_without_a_new_report() {
    let mut thread = recorded_thread();
    provider_turn_update(
        &mut thread,
        "reporting-turn",
        "running",
        Some(json!({
            "usedTokens": 50_000,
            "maxTokens": 200_000,
            "updatedAt": "2026-12-11T00:00:00Z",
        })),
    );
    provider_turn_update(&mut thread, "reporting-turn", "completed", None);
    assert_eq!(
        projection(&thread).provider_turns.last().unwrap().status,
        "completed"
    );
    assert_eq!(thread.context_usage().unwrap().used, 50_000);

    provider_turn_update(&mut thread, "different-turn", "running", None);
    assert!(
        projection(&thread)
            .provider_turns
            .last()
            .unwrap()
            .token_usage
            .is_none()
    );
}

#[test]
fn context_usage_accepts_an_explicit_replacement_and_reset() {
    use serde_json::{Value, json};

    let mut thread = recorded_thread();
    thread.projection.as_mut().unwrap().provider_turns.clear();
    for tokens in [50_000, 60_000] {
        provider_turn_update(
            &mut thread,
            "reporting-turn",
            "running",
            Some(json!({
                "usedTokens": tokens,
                "maxTokens": 200_000,
                "updatedAt": "2026-12-11T00:00:00Z",
            })),
        );
        assert_eq!(thread.context_usage().unwrap().used, tokens);
    }

    provider_turn_update(
        &mut thread,
        "reporting-turn",
        "completed",
        Some(Value::Null),
    );
    provider_turn_update(&mut thread, "reporting-turn", "completed", None);
    assert!(thread.context_usage().is_none());
}

/// The thread as the second recorded snapshot holds it: the provider
/// waits for approval to change files.
fn waiting_thread() -> Thread {
    let mut thread = Thread::default();
    let snapshot = recorded_items()
        .into_iter()
        .filter(|item| matches!(item, ThreadStreamItem::Snapshot { .. }))
        .nth(1)
        .unwrap();
    thread.apply(snapshot);
    thread
}

fn decisions(approval: &PendingApproval<'_>) -> Vec<ApprovalDecision> {
    approval
        .options
        .iter()
        .map(|option| option.decision)
        .collect()
}

#[test]
fn offers_the_approval_the_provider_waits_on() {
    let thread = waiting_thread();
    let approvals = thread.pending_approvals(Locale::English);
    assert_eq!(approvals.len(), 1);
    let approval = &approvals[0];
    assert_eq!(approval.kind, RuntimeRequestKind::FileChange);
    assert!(approval.can_respond);
    assert_eq!(
        decisions(approval),
        [
            ApprovalDecision::Cancel,
            ApprovalDecision::Decline,
            ApprovalDecision::AcceptForSession,
            ApprovalDecision::Accept,
        ],
    );
}

#[test]
fn an_answered_approval_is_no_longer_offered() {
    let mut thread = waiting_thread();
    let mut request = projection(&thread).runtime_requests[0].clone();
    request.status = RuntimeRequestStatus::Resolved;
    let sequence = thread.sequence + 1;
    assert!(thread.apply(event(
        &thread,
        sequence,
        ThreadChange::RuntimeRequest(request)
    )));
    assert!(thread.pending_approvals(Locale::English).is_empty());

    // The recording ends with every request answered.
    assert!(
        recorded_thread()
            .pending_approvals(Locale::English)
            .is_empty()
    );
}

#[test]
fn a_request_whose_provider_is_gone_cannot_be_answered() {
    let mut thread = waiting_thread();
    let projection = thread.projection.as_mut().unwrap();
    projection.runtime_requests[0].response_capability.kind = ResponseCapabilityKind::NotResumable;
    assert!(!thread.pending_approvals(Locale::English)[0].can_respond);
}

#[test]
fn offers_the_providers_own_choices_it_knows() {
    let mut thread = waiting_thread();
    let projection = thread.projection.as_mut().unwrap();
    let request_id = projection.runtime_requests[0].id.clone();
    let item = projection
        .turn_items
        .iter_mut()
        .find(|item| matches!(&item.content, TurnItemContent::ApprovalRequest { request_id: id, .. } if *id == request_id))
        .unwrap();
    let TurnItemContent::ApprovalRequest {
        prompt, options, ..
    } = &mut item.content
    else {
        unreachable!();
    };
    *prompt = Some("rm -rf build".into());
    let option = |decision, label: &str| ApprovalOption {
        decision,
        label: label.into(),
        warning: None,
    };
    *options = Some(vec![
        option(ApprovalDecision::AcceptAlways, "Always"),
        option(ApprovalDecision::Unknown, "Later"),
        option(ApprovalDecision::Decline, "No"),
    ]);

    let approvals = thread.pending_approvals(Locale::English);
    assert_eq!(approvals[0].prompt, Some("rm -rf build"));
    assert_eq!(
        decisions(&approvals[0]),
        [ApprovalDecision::AcceptAlways, ApprovalDecision::Decline],
    );
}

#[test]
fn only_a_known_tool_of_terns_own_is_asked_about_in_terns_words() {
    let sent = "Allow the MCP server to run the tool?";
    let reason = "mcp__tern__tern_thread_send needs permission";
    for (tool, english, korean) in [
        (
            Some("tern.tern_thread_send"),
            Some("Send to a thread?"),
            Some("스레드에 보낼까요?"),
        ),
        (Some("notion.tern_thread_send"), None, None),
        (Some("tern.tern_thread_frobnicate"), None, None),
        (None, None, None),
    ] {
        let mut thread = waiting_thread();
        for item in &mut thread.projection.as_mut().unwrap().turn_items {
            if let TurnItemContent::ApprovalRequest {
                tool_name,
                prompt,
                reason: why,
                ..
            } = &mut item.content
            {
                *tool_name = tool.map(str::to_owned);
                *prompt = Some(sent.into());
                *why = Some(reason.into());
            }
        }
        for (locale, own) in [(Locale::English, english), (Locale::Korean, korean)] {
            let approvals = thread.pending_approvals(locale);
            assert_eq!(approvals[0].prompt, Some(own.unwrap_or(sent)), "{tool:?}");
            assert_eq!(approvals[0].server, own.map(|_| "tern"), "{tool:?}");
            // A reason that names the tool as the wire does is not shown.
            assert_eq!(
                approvals[0].reason,
                own.is_none().then_some(reason),
                "{tool:?}"
            );
        }
    }
}

#[test]
fn a_request_without_its_item_is_still_offered() {
    let mut thread = waiting_thread();
    let projection = thread.projection.as_mut().unwrap();
    projection
        .turn_items
        .retain(|item| !matches!(item.content, TurnItemContent::ApprovalRequest { .. }));
    let approvals = thread.pending_approvals(Locale::English);
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].prompt, None);
    assert_eq!(approvals[0].options.len(), 4);
}

#[test]
fn questions_and_requests_the_user_does_not_answer_are_not_approvals() {
    for kind in [
        RuntimeRequestKind::UserInput,
        RuntimeRequestKind::AuthRefresh,
        RuntimeRequestKind::DynamicToolCall,
    ] {
        let mut thread = waiting_thread();
        thread.projection.as_mut().unwrap().runtime_requests[0].kind = kind;
        assert!(
            thread.pending_approvals(Locale::English).is_empty(),
            "{kind:?}"
        );
    }
}

/// The recorded `question` scenario: one question, asked and answered.
fn question_items() -> Vec<ThreadStreamItem> {
    include_str!("../../../protocol/tests/fixtures/thread-question.jsonl")
        .lines()
        .flat_map(|frame| decode_frame(frame).unwrap())
        .flat_map(|message| match message {
            ServerMessage::Chunk { values, .. } => values,
            other => panic!("expected only chunks, got {other:?}"),
        })
        .map(|value| serde_json::from_value(value).unwrap())
        .collect()
}

#[test]
fn offers_the_questions_the_provider_waits_on() {
    let mut thread = Thread::default();
    let mut asked = Vec::new();
    for item in question_items() {
        thread.apply(item);
        asked.push(thread.pending_questions().len());
    }
    asked.dedup();
    // None, then the question until it is answered, then none.
    assert_eq!(asked, [0, 1, 0]);
    // A question is not an approval.
    assert!(thread.pending_approvals(Locale::English).is_empty());
}

#[test]
fn reads_the_question_while_it_waits() {
    let mut thread = Thread::default();
    for item in question_items() {
        thread.apply(item);
        if let [pending] = thread.pending_questions().as_slice() {
            assert!(pending.can_respond);
            assert_eq!(pending.questions.len(), 1);
            assert_eq!(pending.questions[0].options.len(), 2);
            assert_eq!(pending.questions[0].allow_custom_answer, Some(false));
            return;
        }
    }
    panic!("the question never waited");
}

#[test]
fn lists_messages_queued_behind_the_run() {
    let mut thread = recorded_thread();
    assert!(thread.queued_messages().is_empty());
    let projection = thread.projection.as_mut().unwrap();
    let mut message = |ordinal: u64, text: &str, status: RunStatus| {
        let mut run = projection.runs[0].clone();
        run.id = RunId(format!("run-{ordinal}"));
        run.ordinal = ordinal;
        run.status = status;
        projection.runs.push(run);
        let mut message = projection.messages[0].clone();
        message.id = tern_protocol::ids::MessageId(format!("message-{ordinal}"));
        message.run_id = Some(RunId(format!("run-{ordinal}")));
        message.text = text.into();
        projection.messages.push(message);
    };
    message(3, "third", RunStatus::Queued);
    message(2, "second", RunStatus::Queued);
    // A run that started took its message into the conversation.
    message(4, "started", RunStatus::Running);
    let texts: Vec<&str> = thread
        .queued_messages()
        .iter()
        .map(|message| message.text)
        .collect();
    assert_eq!(texts, ["second", "third"]);
}

#[test]
fn a_moved_message_goes_where_it_was_put() {
    let mut thread = recorded_thread();
    let projection = thread.projection.as_mut().unwrap();
    for (ordinal, position) in [(2, None), (3, Some(1))] {
        let mut run = projection.runs[0].clone();
        run.id = RunId(format!("run-{ordinal}"));
        run.ordinal = ordinal;
        run.status = RunStatus::Queued;
        run.queue_position = position;
        projection.runs.push(run);
        let mut message = projection.messages[0].clone();
        message.id = tern_protocol::ids::MessageId(format!("message-{ordinal}"));
        message.run_id = Some(RunId(format!("run-{ordinal}")));
        message.text = format!("sent {ordinal}");
        projection.messages.push(message);
    }
    let texts: Vec<&str> = thread
        .queued_messages()
        .iter()
        .map(|message| message.text)
        .collect();
    assert_eq!(texts, ["sent 3", "sent 2"]);
}

/// The recorded thread with a run under way in a provider session that
/// steers as `turns` says, and one message queued behind it.
fn running_with_queue(turns: TurnCapabilities) -> Thread {
    use tern_protocol::ids::{MessageId, ProviderSessionId, ProviderThreadId};
    let mut thread = recorded_thread();
    let projection = thread.projection.as_mut().unwrap();
    let attempt = projection.attempts[0].id.clone();
    let mut active = projection.runs[0].clone();
    active.id = RunId("active".into());
    active.ordinal = 2;
    active.status = RunStatus::Running;
    active.active_attempt_id = Some(attempt.clone());
    active.provider_thread_id = None;
    let mut queued = active.clone();
    queued.id = RunId("queued".into());
    queued.ordinal = 3;
    queued.status = RunStatus::Queued;
    queued.active_attempt_id = None;
    projection.runs.extend([active, queued]);
    let mut message = projection.messages[0].clone();
    message.id = MessageId("queued-message".into());
    message.run_id = Some(RunId("queued".into()));
    projection.messages.push(message);
    let session = ProviderSessionId("session".into());
    projection.thread.active_provider_thread_id = Some(ProviderThreadId("provider".into()));
    projection.provider_threads = vec![ProviderThread {
        id: ProviderThreadId("provider".into()),
        provider_instance_id: None,
        app_thread_id: Some(projection.thread.id.clone()),
        provider_session_id: Some(session.clone()),
        status: "active".into(),
        first_run_ordinal: Some(1),
        native_thread_ref: None,
    }];
    projection.provider_sessions = vec![ProviderSession {
        id: session,
        status: "ready".into(),
        capabilities: ProviderCapabilities { turns },
    }];
    projection.provider_turns = vec![ProviderTurn {
        id: "turn".into(),
        provider_thread_id: None,
        ordinal: 1,
        run_attempt_id: Some(attempt),
        status: "running".into(),
        token_usage: None,
    }];
    thread
}

fn steer_into(thread: &Thread) -> Option<RunId> {
    let queued = thread.queued_messages();
    assert_eq!(queued.len(), 1);
    queued[0].steer_into.cloned()
}

fn restarts() -> TurnCapabilities {
    TurnCapabilities {
        supports_active_steering: false,
        supports_interrupt: true,
        supports_steering_by_interrupt_restart: true,
        ..TurnCapabilities::default()
    }
}

#[test]
fn a_queued_message_joins_a_running_turn_the_provider_can_steer() {
    let active = Some(RunId("active".into()));
    assert_eq!(steer_into(&running_with_queue(restarts())), active);
    let cannot = TurnCapabilities {
        supports_steering_by_interrupt_restart: false,
        ..restarts()
    };
    assert_eq!(steer_into(&running_with_queue(cannot)), None);
}

#[test]
fn queued_automatic_deliveries_cannot_join_a_running_turn() {
    for (field, value) in [
        (
            "delegatedCompletion",
            serde_json::json!({ "parentRunId": "origin" }),
        ),
        (
            "notification",
            serde_json::json!({ "summary": "Checks finished." }),
        ),
    ] {
        let mut thread = running_with_queue(restarts());
        let mut payload = serde_json::json!({
            "id": "queued-message",
            "runId": "queued",
            "role": "user",
            "text": "Automatic delivery",
            "createdBy": "agent",
            "creationSource": "server",
        });
        payload[field] = value;
        let message = serde_json::from_value(payload).unwrap();
        let projection = thread.projection.as_mut().unwrap();
        *projection.messages.last_mut().unwrap() = message;

        let queued = thread.queued_messages();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].attribution, Some(Attribution::Server));
        assert!(!queued[0].can_send_now(), "{field}");

        thread.projection.as_mut().unwrap().runs[1].status = RunStatus::Completed;
        assert!(thread.queued_messages()[0].can_send_now(), "{field}");
    }
}

#[test]
fn a_queued_message_starts_its_own_run_only_while_none_is_under_way() {
    let running = running_with_queue(restarts());
    assert!(!running.queued_messages()[0].starts_now);

    // A stop holds the queue: its messages can start a run of their own.
    let mut stopped = running_with_queue(restarts());
    let projection = stopped.projection.as_mut().unwrap();
    projection.runs[1].status = RunStatus::Interrupted;
    projection.runs[2].queue_held = true;
    let queued = stopped.queued_messages();
    assert!(queued[0].starts_now);
    assert_eq!(queued[0].steer_into, None);

    let projection = stopped.projection.as_mut().unwrap();
    projection.thread.archived_at = Some("2026-12-02T00:00:00Z".into());
    assert!(!stopped.queued_messages()[0].starts_now);
}

#[test]
fn a_stopped_run_or_a_fresh_start_cannot_be_joined() {
    let mut stopped = running_with_queue(restarts());
    let projection = stopped.projection.as_mut().unwrap();
    let mut request = projection.turn_items[0].clone();
    request.id = TurnItemId("interrupt".into());
    request.run_id = Some(RunId("active".into()));
    request.content = TurnItemContent::RunInterruptRequest;
    projection.turn_items.push(request);
    assert_eq!(steer_into(&stopped), None);

    let mut fresh = running_with_queue(restarts());
    let projection = fresh.projection.as_mut().unwrap();
    projection.runs.last_mut().unwrap().fresh_context = true;
    assert_eq!(steer_into(&fresh), None);
}

#[test]
fn a_message_sent_now_steers_only_a_run_that_can_take_it() {
    assert!(running_with_queue(restarts()).can_steer());
    let cannot = TurnCapabilities {
        supports_steering_by_interrupt_restart: false,
        ..restarts()
    };
    assert!(!running_with_queue(cannot).can_steer());

    let mut stopped = running_with_queue(restarts());
    let projection = stopped.projection.as_mut().unwrap();
    let mut request = projection.turn_items[0].clone();
    request.id = TurnItemId("interrupt".into());
    request.run_id = Some(RunId("active".into()));
    request.content = TurnItemContent::RunInterruptRequest;
    projection.turn_items.push(request);
    assert!(!stopped.can_steer());
}

/// `thread` with a compaction of the run under way in `status`.
fn compacting(mut thread: Thread, status: TurnItemStatus) -> Thread {
    let projection = thread.projection.as_mut().unwrap();
    let mut compaction = projection.turn_items[0].clone();
    compaction.id = TurnItemId("compaction".into());
    compaction.run_id = Some(RunId("active".into()));
    compaction.status = status;
    compaction.content = TurnItemContent::Compaction {
        summary: None,
        after_token_count: None,
    };
    projection.turn_items.push(compaction);
    thread
}

#[test]
fn a_compaction_takes_a_steer_only_where_the_provider_keeps_it_running() {
    let running = compacting(running_with_queue(restarts()), TurnItemStatus::Running);
    assert!(!running.can_steer());
    let keeps_running = TurnCapabilities {
        active_steering_during_compaction: true,
        ..restarts()
    };
    let running = compacting(running_with_queue(keeps_running), TurnItemStatus::Running);
    assert!(running.can_steer());
    let done = compacting(running_with_queue(restarts()), TurnItemStatus::Completed);
    assert!(done.can_steer());
}

#[test]
fn a_compact_command_takes_no_steer_until_it_settles() {
    let with_command = |status| {
        let mut thread = running_with_queue(TurnCapabilities {
            active_steering_during_compaction: true,
            ..restarts()
        });
        let projection = thread.projection.as_mut().unwrap();
        let mut message = projection.messages[0].clone();
        message.id = tern_protocol::ids::MessageId("compact".into());
        message.run_id = Some(RunId("active".into()));
        message.text = " /Compact ".into();
        projection.messages.push(message);
        match status {
            Some(status) => compacting(thread, status),
            None => thread,
        }
    };
    assert!(!with_command(None).can_steer());
    assert!(!with_command(Some(TurnItemStatus::Running)).can_steer());
    assert!(with_command(Some(TurnItemStatus::Completed)).can_steer());
}

#[test]
fn a_starting_run_takes_a_steer_before_its_session_attaches() {
    let mut starting = running_with_queue(restarts());
    let projection = starting.projection.as_mut().unwrap();
    projection.provider_sessions.clear();
    projection.provider_turns.clear();
    let active = projection
        .runs
        .iter_mut()
        .find(|run| run.id.0 == "active")
        .unwrap();
    active.status = RunStatus::Starting;
    assert_eq!(steer_into(&starting), Some(RunId("active".into())));
    // Running without a provider turn to join, it cannot.
    let projection = starting.projection.as_mut().unwrap();
    let active = projection
        .runs
        .iter_mut()
        .find(|run| run.id.0 == "active")
        .unwrap();
    active.status = RunStatus::Running;
    assert_eq!(steer_into(&starting), None);
}

#[test]
fn suggests_the_next_prompt_only_after_the_latest_run_completed() {
    let mut thread = recorded_thread();
    let run = projection(&thread).runs[0].id.clone();
    assert_eq!(projection(&thread).runs[0].status, RunStatus::Completed);
    let suggestion = |run: &RunId, text: &str| PromptSuggestion {
        run_id: run.clone(),
        text: text.into(),
    };
    let current = suggestion(&run, "Add tests for clamp");
    assert_eq!(
        thread.suggested_prompt(Some(&current), None),
        Some(&current)
    );
    // Put away for this run, it stays away.
    assert_eq!(thread.suggested_prompt(Some(&current), Some(&run)), None);
    assert_eq!(
        thread.suggested_prompt(Some(&suggestion(&run, "  ")), None),
        None
    );
    assert_eq!(thread.suggested_prompt(None, None), None);
    // A suggestion for an older run is out of date.
    let older = suggestion(&RunId("older".into()), "Old idea");
    assert_eq!(thread.suggested_prompt(Some(&older), None), None);
    // While a newer run works, there is nothing to suggest.
    let projection = thread.projection.as_mut().unwrap();
    let mut newer = projection.runs[0].clone();
    newer.id = RunId("newer".into());
    newer.ordinal += 1;
    newer.status = RunStatus::Running;
    projection.runs.push(newer);
    assert_eq!(thread.suggested_prompt(Some(&current), None), None);
}

#[test]
fn a_held_queue_waits_for_the_user() {
    let mut thread = recorded_thread();
    assert!(!thread.is_working());
    let projection = thread.projection.as_mut().unwrap();
    let mut run = projection.runs[0].clone();
    run.id = RunId("queued".into());
    run.status = RunStatus::Queued;
    run.queue_held = true;
    projection.runs.push(run);
    assert!(thread.queue_held());
    assert!(!thread.is_working());
    thread
        .projection
        .as_mut()
        .unwrap()
        .runs
        .last_mut()
        .unwrap()
        .queue_held = false;
    assert!(!thread.queue_held());
    assert!(thread.is_working());
}

#[test]
fn works_while_the_run_is_live() {
    let mut thread = Thread::default();
    let mut working = Vec::new();
    for item in recorded_items() {
        thread.apply(item);
        working.push(thread.is_working());
    }
    working.dedup();
    // Idle before the message, live through the approval, idle after the turn.
    assert_eq!(working, [false, true, false]);
}

#[test]
fn lists_the_messages_in_order() {
    let thread = recorded_thread();
    assert_eq!(
        texts(&thread),
        [
            (Author::User, "hi"),
            (
                Author::Assistant,
                "The project has a single math module. I will add a `clamp` helper beside `sum`.",
            ),
            (Author::Assistant, "## Done"),
        ],
    );
    assert!(thread.messages().all(|message| !message.streaming));
}

#[test]
fn a_streamed_update_replaces_its_row() {
    let mut thread = Thread::default();
    let mut lengths = Vec::new();
    for item in recorded_items() {
        let changed = thread.apply(item);
        let streaming: Vec<usize> = thread
            .messages()
            .filter(|message| message.streaming)
            .map(|message| message.text.len())
            .collect();
        if changed && !streaming.is_empty() {
            assert_eq!(streaming.len(), 1);
            lengths.push(streaming[0]);
        }
    }
    // The last answer streams in two parts before it completes.
    lengths.dedup();
    assert!(lengths.len() >= 2, "{lengths:?}");
    assert_eq!(texts(&recorded_thread()).len(), 3);
}

#[test]
fn ignores_an_event_the_snapshot_already_covers() {
    let mut thread = recorded_thread();
    let before = thread.clone();
    let (mut item, _) = first_message(&thread);
    item.status = TurnItemStatus::Failed;

    let stale = event(
        &thread,
        thread.sequence,
        ThreadChange::TurnItem(Box::new(item)),
    );
    assert!(!thread.apply(stale));
    assert_eq!(thread, before);
}

#[test]
fn ignores_an_event_of_another_thread() {
    let mut thread = recorded_thread();
    let before = projection(&thread).clone();
    let (mut item, _) = first_message(&thread);
    item.status = TurnItemStatus::Failed;
    let sequence = thread.sequence + 1;

    let foreign = ThreadStreamItem::Event {
        sequence,
        event: Box::new(ThreadEvent {
            thread_id: tern_protocol::ids::ThreadId("another".into()),
            change: ThreadChange::TurnItem(Box::new(item)),
        }),
    };
    assert!(!thread.apply(foreign));
    assert_eq!(projection(&thread), &before);
    // The cursor still moves, so a resume does not replay the event.
    assert_eq!(thread.sequence, sequence);
}

#[test]
fn an_unknown_event_only_moves_the_cursor() {
    let mut thread = recorded_thread();
    let before = projection(&thread).clone();
    let sequence = thread.sequence + 5;

    assert!(!thread.apply(event(&thread, sequence, ThreadChange::Other)));
    assert_eq!(projection(&thread), &before);
    assert_eq!(thread.sequence, sequence);
}

#[test]
fn a_new_item_lands_in_ordinal_order() {
    let mut thread = recorded_thread();
    let rows = projection(&thread).visible_turn_items.len();
    let (mut item, _) = first_message(&thread);
    // Between the second and the third recorded item.
    item.id = TurnItemId("turn-item:late".into());
    item.ordinal = projection(&thread).visible_turn_items[1].item.ordinal;

    let sequence = thread.sequence + 1;
    assert!(thread.apply(event(
        &thread,
        sequence,
        ThreadChange::TurnItem(Box::new(item))
    )));

    let visible = &projection(&thread).visible_turn_items;
    assert_eq!(visible.len(), rows + 1);
    let ordinals: Vec<u64> = visible.iter().map(|row| row.item.ordinal).collect();
    assert!(ordinals.is_sorted(), "{ordinals:?}");
    assert!(
        visible
            .iter()
            .enumerate()
            .all(|(position, row)| row.position as usize == position)
    );
    assert_eq!(
        visible
            .iter()
            .filter(|row| row.source_item_id.as_str() == "turn-item:late")
            .count(),
        1,
    );
}

#[test]
fn a_rolled_back_run_leaves_the_conversation() {
    let mut thread = recorded_thread();
    let items = projection(&thread).turn_items.len();
    let (_, mut run) = first_message(&thread);
    run.status = RunStatus::RolledBack;

    let sequence = thread.sequence + 1;
    assert!(thread.apply(event(&thread, sequence, ThreadChange::Run(run))));

    assert!(projection(&thread).visible_turn_items.is_empty());
    assert_eq!(thread.messages().count(), 0);
    // The items stay, so a later change of the run can bring them back.
    assert_eq!(projection(&thread).turn_items.len(), items);
}

#[test]
fn queued_input_shows_once_its_run_starts() {
    let mut thread = recorded_thread();
    let rows = projection(&thread).visible_turn_items.len();
    let (mut item, mut run) = first_message(&thread);
    let TurnItemContent::UserMessage { input_intent, .. } = &mut item.content else {
        unreachable!();
    };
    *input_intent = UserMessageInputIntent::QueuedTurn;
    run.status = RunStatus::Queued;
    run.started_at = None;
    let mut sequence = thread.sequence;
    let mut next = |thread: &mut Thread, change| {
        sequence += 1;
        let item = event(thread, sequence, change);
        thread.apply(item)
    };

    // The run goes back to the queue: its input leaves the conversation.
    assert!(next(
        &mut thread,
        ThreadChange::TurnItem(Box::new(item.clone()))
    ));
    assert!(next(&mut thread, ThreadChange::Run(run.clone())));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);
    assert_eq!(texts(&thread)[0].0, Author::Assistant);

    // An update to the hidden item does not bring it back.
    assert!(next(
        &mut thread,
        ThreadChange::TurnItem(Box::new(item.clone()))
    ));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);

    // A run cancelled before it started never delivered its input.
    run.status = RunStatus::Cancelled;
    assert!(next(&mut thread, ThreadChange::Run(run.clone())));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);

    run.status = RunStatus::Queued;
    assert!(next(&mut thread, ThreadChange::Run(run.clone())));
    run.status = RunStatus::Starting;
    assert!(next(&mut thread, ThreadChange::Run(run)));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows);
    assert_eq!(texts(&thread)[0], (Author::User, "hi"));
    assert_eq!(projection(&thread).visible_turn_items[0].position, 0);
}

#[test]
fn pending_queued_input_is_not_a_message_yet() {
    let mut thread = recorded_thread();
    let (mut item, _) = first_message(&thread);
    let TurnItemContent::UserMessage { input_intent, .. } = &mut item.content else {
        unreachable!();
    };
    *input_intent = UserMessageInputIntent::QueuedTurn;
    item.status = TurnItemStatus::Pending;

    let sequence = thread.sequence + 1;
    assert!(thread.apply(event(
        &thread,
        sequence,
        ThreadChange::TurnItem(Box::new(item))
    )));
    // The row is there, as on the server, but it is not shown as a message.
    assert_eq!(
        projection(&thread).visible_turn_items[0].item.status,
        TurnItemStatus::Pending
    );
    assert_eq!(texts(&thread)[0].0, Author::Assistant);
}

#[test]
fn a_superseded_interrupt_result_shows_only_with_its_request() {
    let mut thread = recorded_thread();
    let rows = projection(&thread).visible_turn_items.len();
    let (message, _) = first_message(&thread);
    let mut attempt = projection(&thread).attempts[0].clone();
    attempt.status = RunAttemptStatus::Superseded;
    let part = |id: &str, ordinal, content| TurnItem {
        id: TurnItemId(id.into()),
        node_id: Some(attempt.root_node_id.clone()),
        ordinal,
        content,
        ..message.clone()
    };
    let result = part(
        "turn-item:result",
        9_000_002,
        TurnItemContent::RunInterruptResult,
    );
    let request = part(
        "turn-item:request",
        9_000_001,
        TurnItemContent::RunInterruptRequest,
    );
    let mut sequence = thread.sequence;
    let mut next = |thread: &mut Thread, change| {
        sequence += 1;
        let item = event(thread, sequence, change);
        thread.apply(item)
    };

    // The result of a plain steer: its attempt is superseded and nothing asked for it.
    next(
        &mut thread,
        ThreadChange::TurnItem(Box::new(result.clone())),
    );
    assert_eq!(projection(&thread).visible_turn_items.len(), rows + 1);
    next(&mut thread, ThreadChange::RunAttempt(attempt));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows);

    // A stop-then-steer leaves a request, and then both show.
    next(&mut thread, ThreadChange::TurnItem(Box::new(request)));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows + 1);
    next(&mut thread, ThreadChange::TurnItem(Box::new(result)));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows + 2);
}

/// The recorded thread as a bounded snapshot holds it: without its first
/// `older` rows, which the server keeps for a page before `cursor`.
fn bounded(older: usize, cursor: &str) -> (Thread, Vec<ProjectedTurnItem>) {
    let mut whole = projection(&recorded_thread()).clone();
    let page: Vec<ProjectedTurnItem> = whole.visible_turn_items.drain(..older).collect();
    renumber(&mut whole.visible_turn_items);
    whole
        .turn_items
        .retain(|item| !page.iter().any(|row| row.source_item_id == item.id));
    let mut thread = Thread::default();
    thread.apply(ThreadStreamItem::Snapshot {
        snapshot_sequence: recorded_thread().sequence,
        projection: Box::new(whole),
        history_cursor: Some(cursor.to_owned()),
        has_more_history: true,
        questions: None,
    });
    (thread, page)
}

fn page(items: Vec<ProjectedTurnItem>, next: Option<&str>) -> ThreadHistoryPage {
    ThreadHistoryPage {
        items,
        has_more_history: next.is_some(),
        next_cursor: next.map(str::to_owned),
    }
}

fn row_ids(thread: &Thread) -> Vec<&str> {
    projection(thread)
        .visible_turn_items
        .iter()
        .map(|row| row.source_item_id.as_str())
        .collect()
}

#[test]
fn an_older_page_goes_before_the_loaded_rows() {
    let whole = recorded_thread();
    let (mut thread, older) = bounded(2, "c1");
    assert!(thread.has_older());

    let cursor = thread.request_older().unwrap();
    assert!(thread.apply_older(&cursor, page(older, None)));

    assert_eq!(row_ids(&thread), row_ids(&whole));
    assert!(
        projection(&thread)
            .visible_turn_items
            .iter()
            .enumerate()
            .all(|(position, row)| row.position as usize == position)
    );
    assert_eq!(texts(&thread), texts(&whole));
    let mut held: Vec<&str> = projection(&thread)
        .turn_items
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    let mut all: Vec<&str> = projection(&whole)
        .turn_items
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    held.sort();
    all.sort();
    assert_eq!(held, all);
    // The beginning is reached, so nothing more is asked for.
    assert!(!thread.has_older());
    assert_eq!(thread.request_older(), None);
}

#[test]
fn asks_for_one_older_page_at_a_time() {
    let (mut thread, mut older) = bounded(2, "c1");
    assert_eq!(thread.request_older().as_deref(), Some("c1"));
    assert!(thread.loading_older());
    assert_eq!(thread.request_older(), None);

    let first = older.split_off(1);
    assert!(thread.apply_older("c1", page(first, Some("c2"))));
    assert!(!thread.loading_older());
    assert!(thread.has_older());
    assert_eq!(thread.request_older().as_deref(), Some("c2"));
    assert!(thread.apply_older("c2", page(older, None)));
    assert_eq!(row_ids(&thread), row_ids(&recorded_thread()));
}

#[test]
fn older_pages_stop_on_a_repeated_cursor() {
    let (mut thread, mut older) = bounded(2, "c1");
    for (cursor, next) in [("c1", "c2"), ("c2", "c1")] {
        assert_eq!(thread.request_older().as_deref(), Some(cursor));
        assert!(thread.apply_older(cursor, page(vec![older.pop().unwrap()], Some(next))));
    }
    assert!(!thread.has_older());
    assert_eq!(thread.request_older(), None);
}

#[test]
fn a_page_repeats_no_row_it_shares_with_the_loaded_ones() {
    let whole = recorded_thread();
    let (mut thread, mut older) = bounded(2, "c1");
    // The page reaches into the loaded rows, which the stream has updated since.
    let mut shared = projection(&thread).visible_turn_items[0].clone();
    older.push(shared.clone());
    shared.item.status = TurnItemStatus::Failed;
    projection_mut(&mut thread).visible_turn_items[0] = shared.clone();

    let cursor = thread.request_older().unwrap();
    assert!(thread.apply_older(&cursor, page(older, None)));

    assert_eq!(row_ids(&thread), row_ids(&whole));
    assert_eq!(projection(&thread).visible_turn_items[2].item, shared.item);
}

fn projection_mut(thread: &mut Thread) -> &mut ThreadProjection {
    thread.projection.as_mut().unwrap()
}

#[test]
fn a_page_asked_for_before_a_new_snapshot_is_dropped() {
    let (mut thread, older) = bounded(2, "c1");
    let cursor = thread.request_older().unwrap();
    let (fresh, _) = bounded(2, "c1");
    let snapshot = ThreadStreamItem::Snapshot {
        snapshot_sequence: fresh.sequence,
        projection: Box::new(projection(&fresh).clone()),
        history_cursor: Some("c1".into()),
        has_more_history: true,
        questions: None,
    };
    thread.apply(snapshot);

    let before = thread.clone();
    assert!(!thread.apply_older(&cursor, page(older, None)));
    assert_eq!(thread, before);
    // The new snapshot's own page can still be asked for.
    assert_eq!(thread.request_older().as_deref(), Some("c1"));
}

#[test]
fn a_page_that_failed_can_be_asked_for_again() {
    let (mut thread, older) = bounded(2, "c1");
    let cursor = thread.request_older().unwrap();
    thread.older_failed(&cursor, "timed out".into());
    assert_eq!(thread.older_error(), Some("timed out"));
    assert!(!thread.loading_older());

    assert_eq!(thread.request_older().as_deref(), Some("c1"));
    assert_eq!(thread.older_error(), None);
    assert!(thread.apply_older("c1", page(older, None)));
    assert_eq!(row_ids(&thread), row_ids(&recorded_thread()));
}

#[test]
fn a_page_leaves_out_rows_the_stream_has_hidden_since() {
    let (mut thread, older) = bounded(2, "c1");
    let (_, mut run) = first_message(&recorded_thread());
    run.status = RunStatus::RolledBack;
    let sequence = thread.sequence + 1;
    thread.apply(event(&thread, sequence, ThreadChange::Run(run)));

    let cursor = thread.request_older().unwrap();
    assert!(!thread.apply_older(&cursor, page(older, None)));
    assert!(projection(&thread).visible_turn_items.is_empty());
    assert!(!thread.has_older());
}

#[test]
fn the_stream_still_updates_rows_after_a_page() {
    let (mut thread, older) = bounded(2, "c1");
    let cursor = thread.request_older().unwrap();
    thread.apply_older(&cursor, page(older, None));
    let rows = projection(&thread).visible_turn_items.len();

    // A streamed update to the newest row keeps its place.
    let mut newest = projection(&thread).visible_turn_items[rows - 1]
        .item
        .clone();
    newest.status = TurnItemStatus::Failed;
    let sequence = thread.sequence + 1;
    assert!(thread.apply(event(
        &thread,
        sequence,
        ThreadChange::TurnItem(Box::new(newest.clone()))
    )));
    assert_eq!(projection(&thread).visible_turn_items.len(), rows);
    assert_eq!(
        projection(&thread).visible_turn_items[rows - 1].item,
        newest
    );

    // A new item lands after every row, old and new.
    let mut next = newest;
    next.id = TurnItemId("turn-item:next".into());
    next.ordinal += 1;
    assert!(thread.apply(event(
        &thread,
        sequence + 1,
        ThreadChange::TurnItem(Box::new(next))
    )));
    assert_eq!(row_ids(&thread).last(), Some(&"turn-item:next"));
    assert_eq!(row_ids(&thread).len(), rows + 1);
}

#[test]
fn the_provider_session_id_is_the_active_provider_thread_s_own() {
    use tern_protocol::ids::ProviderThreadId;
    let mut thread = recorded_thread();
    let projection = thread.projection.as_mut().unwrap();
    projection.thread.active_provider_thread_id = Some(ProviderThreadId("active".into()));
    let provider_thread = |id: &str, native: Option<&str>| ProviderThread {
        id: ProviderThreadId(id.into()),
        provider_instance_id: None,
        app_thread_id: None,
        provider_session_id: None,
        status: "active".into(),
        first_run_ordinal: Some(1),
        native_thread_ref: native
            .map(|id| serde_json::json!({ "driver": "claude", "nativeId": id })),
    };
    projection.provider_threads = vec![
        provider_thread("old", Some("old-session")),
        provider_thread("active", None),
    ];
    assert_eq!(thread.provider_session_id(), None);
    thread.projection.as_mut().unwrap().provider_threads[1] =
        provider_thread("active", Some("native-session"));
    assert_eq!(thread.provider_session_id(), Some("native-session"));
}

#[test]
fn the_task_list_is_the_newest_one_the_agent_wrote() {
    use tern_protocol::thread::{PlanStep, PlanStepStatus};
    assert_eq!(Thread::default().task_list(), None);
    let mut thread = recorded_thread();
    let step = |text: &str, status| PlanStep {
        text: text.into(),
        status,
    };
    let projection = thread.projection.as_mut().unwrap();
    let mut list = |steps: Vec<PlanStep>| {
        let mut row = projection.visible_turn_items[0].clone();
        row.item.content = TurnItemContent::TodoList { steps };
        projection.visible_turn_items.push(row);
    };
    list(vec![step("Read", PlanStepStatus::Running)]);
    list(vec![
        step("Read", PlanStepStatus::Completed),
        step("Write", PlanStepStatus::Pending),
    ]);
    let tasks = thread.task_list().unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].status, PlanStepStatus::Completed);
}

/// A run of the recorded thread's, as `r<ordinal>`, started from the
/// message `m-r<ordinal>`.
fn run_at(ordinal: u64, status: RunStatus, started: bool) -> Run {
    let mut run = projection(&recorded_thread()).runs[0].clone();
    run.id = RunId(format!("r{ordinal}"));
    run.ordinal = ordinal;
    run.user_message_id = tern_protocol::ids::MessageId(format!("m-r{ordinal}"));
    run.status = status;
    run.started_at = started.then(|| "2026-12-01T09:00:00.000Z".to_owned());
    run
}

/// A row of the run `r<ordinal>`: its prompt or the work after it.
#[derive(Clone, Copy)]
enum Part {
    Prompt,
    Work,
}

fn run_row(ordinal: u64, part: Part) -> ProjectedTurnItem {
    let mut row = projection(&recorded_thread()).visible_turn_items[0].clone();
    row.item.run_id = Some(RunId(format!("r{ordinal}")));
    match (&mut row.item.content, part) {
        (content, Part::Work) => {
            *content = TurnItemContent::AssistantMessage {
                message_id: tern_protocol::ids::MessageId(format!("a-r{ordinal}")),
                text: "Done".into(),
                streaming: false,
            }
        }
        (
            TurnItemContent::UserMessage {
                message_id,
                input_intent,
                ..
            },
            Part::Prompt,
        ) => {
            *message_id = tern_protocol::ids::MessageId(format!("m-r{ordinal}"));
            *input_intent = UserMessageInputIntent::TurnStart;
        }
        (other, _) => panic!("expected the recorded prompt, got {other:?}"),
    }
    row
}

const RESTARTED: &str =
    "Cancelled because the server restarted before the provider work completed.";

/// Shortly after the restart in [`cancelled_by_restart`].
fn after_restart() -> jiff::Timestamp {
    "2026-12-01T10:00:00Z".parse().unwrap()
}

/// A thread whose run `r1` a server restart cancelled, with the server's
/// notice on it.
fn cancelled_by_restart(message: &str) -> Thread {
    let mut thread = recorded_thread();
    let projection = thread.projection.as_mut().unwrap();
    let mut run = run_at(1, RunStatus::Cancelled, true);
    run.completed_at = Some("2026-12-01T09:05:00.000Z".into());
    run.provider_instance_id = Some("codex".into());
    run.active_attempt_id = Some(tern_protocol::ids::RunAttemptId("r1:1".into()));
    projection.thread.provider_instance_id = Some("codex".into());
    projection.runs = vec![run];
    let mut notice = run_row(1, Part::Work);
    notice.item.id = TurnItemId("notice-r1".into());
    notice.item.content = TurnItemContent::SystemNotice {
        message: message.into(),
        level: None,
        mcp_sign_in: None,
        mcp_startup: None,
    };
    projection.visible_turn_items = vec![run_row(1, Part::Prompt), run_row(1, Part::Work), notice];
    projection.turn_items.clear();
    projection.runtime_requests.clear();
    projection.provider_turns.clear();
    thread
}

fn retried_run(thread: &Thread) -> Option<&str> {
    thread
        .restart_retry(after_restart())
        .map(|retry| retry.run.0.as_str())
}

fn with(mut thread: Thread, change: impl FnOnce(&mut ThreadProjection)) -> Thread {
    change(thread.projection.as_mut().unwrap());
    thread
}

#[test]
fn offers_to_retry_a_turn_a_restart_or_shutdown_cancelled_on_its_notice() {
    let thread = cancelled_by_restart(RESTARTED);
    let retry = thread.restart_retry(after_restart()).unwrap();
    assert_eq!(retry.notice.0, "notice-r1");
    assert_eq!(retry.run.0, "r1");
    let shut_down = cancelled_by_restart(
        "Cancelled because the server shut down before the provider work completed.",
    );
    assert_eq!(retried_run(&shut_down), Some("r1"));
    // Other notices, and a run that was not cancelled, offer none.
    assert_eq!(
        retried_run(&cancelled_by_restart("Stopped: rate limited")),
        None
    );
    let failed = with(cancelled_by_restart(RESTARTED), |projection| {
        projection.runs[0].status = RunStatus::Failed;
    });
    assert_eq!(retried_run(&failed), None);
}

#[test]
fn a_retry_is_offered_only_until_another_run_starts() {
    let later = |status: RunStatus, started: bool| {
        with(cancelled_by_restart(RESTARTED), move |projection| {
            let mut run = run_at(2, status, started);
            run.completed_at = Some("2026-12-01T09:30:00.000Z".into());
            projection.runs.push(run);
        })
    };
    assert_eq!(retried_run(&later(RunStatus::Completed, true)), None);
    assert_eq!(retried_run(&later(RunStatus::Starting, false)), None);
    // A run cancelled before it started supersedes nothing.
    assert_eq!(retried_run(&later(RunStatus::Cancelled, false)), Some("r1"));
    // Nor does a queue a stop held, which waits for the user.
    let held = with(cancelled_by_restart(RESTARTED), |projection| {
        let mut run = run_at(2, RunStatus::Queued, false);
        run.queue_held = true;
        projection.runs.push(run);
    });
    assert_eq!(retried_run(&held), Some("r1"));
}

#[test]
fn a_retry_is_not_offered_where_the_server_would_not_continue_the_run() {
    let blocked = |change: fn(&mut ThreadProjection)| {
        retried_run(&with(cancelled_by_restart(RESTARTED), change)).is_none()
    };
    assert!(blocked(|projection| {
        projection.thread.archived_at = Some("2026-12-01T09:10:00.000Z".into());
    }));
    assert!(blocked(|projection| {
        projection.thread.settled_override = Some("settled".into());
    }));
    assert!(blocked(|projection| {
        projection.thread.snoozed_until = Some("2026-12-02T09:00:00.000Z".into());
    }));
    // Snoozed without end.
    assert!(blocked(|projection| {
        projection.thread.snoozed_until = Some("9999-12-31T23:59:59.000Z".into());
    }));
    // The model moved to another provider since.
    assert!(blocked(|projection| {
        projection.thread.provider_instance_id = Some("claude".into());
    }));
    // The user had stopped it.
    assert!(blocked(|projection| {
        let mut stop = projection.visible_turn_items[2].item.clone();
        stop.content = TurnItemContent::RunInterruptRequest;
        projection.turn_items.push(stop);
    }));
    // Its turn had ended before the restart.
    assert!(blocked(|projection| {
        projection.provider_turns.push(
            serde_json::from_value(serde_json::json!({
                "id": "turn-1",
                "ordinal": 1,
                "runAttemptId": "r1:1",
                "status": "completed",
            }))
            .unwrap(),
        );
    }));
    // An approval still waits on the user.
    assert!(blocked(|projection| {
        projection.runtime_requests.push(
            serde_json::from_value(serde_json::json!({
                "id": "request-1",
                "kind": "command",
                "status": "pending",
                "responseCapability": { "type": "live" },
            }))
            .unwrap(),
        );
    }));
    // A snooze that has ended no longer holds it.
    assert!(!blocked(|projection| {
        projection.thread.snoozed_until = Some("2026-12-01T09:30:00.000Z".into());
    }));
}

/// The rows of `questions`, each with its answer, in a run of its own.
fn asked_and_answered(questions: std::ops::Range<usize>) -> Vec<ProjectedTurnItem> {
    let row = |id: String, question: usize, answer: bool| {
        let ordinal = 2 * question + usize::from(answer);
        let mut item = json!({
            "id": id, "threadId": "t", "runId": format!("run-{question}"),
            "ordinal": ordinal, "status": "completed", "messageId": id, "text": "Words",
        });
        item["type"] = json!(["user_message", "assistant_message"][usize::from(answer)]);
        item["inputIntent"] = json!("turn_start");
        let row = json!({
            "position": ordinal, "visibility": "local",
            "sourceThreadId": "t", "sourceItemId": id, "item": item,
        });
        serde_json::from_value(row).unwrap()
    };
    questions
        .flat_map(|n| {
            [
                row(format!("q{n}"), n, false),
                row(format!("a{n}"), n, true),
            ]
        })
        .collect()
}

/// The snapshot of a thread of `count` questions, with the rows from the
/// answer to question `first` on.
fn listed(count: usize, first: usize) -> ThreadStreamItem {
    let questions: Vec<_> = (0..count)
        .map(|n| {
            json!({
                "sourceThreadId": "t", "sourceItemId": format!("q{n}"), "runId": format!("run-{n}"),
            })
        })
        .collect();
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "t" }, "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": [],
        },
        "historyCursor": "c1", "hasMoreHistory": true, "questions": questions,
    });
    let mut snapshot = serde_json::from_value(snapshot).unwrap();
    if let ThreadStreamItem::Snapshot { projection, .. } = &mut snapshot {
        projection.visible_turn_items = asked_and_answered(first..count).split_off(1);
    }
    snapshot
}

fn older_questions(thread: &Thread) -> Vec<&str> {
    thread
        .older_questions()
        .iter()
        .map(|question| question.source_item_id.as_str())
        .collect()
}

#[test]
fn a_question_is_listed_until_its_row_is_loaded() {
    let mut thread = Thread::default();
    thread.apply(listed(9, 5));
    // The rows start amid the turn of the last question before them.
    assert_eq!(
        older_questions(&thread),
        ["q0", "q1", "q2", "q3", "q4", "q5"]
    );

    let cursor = thread.request_older().unwrap();
    let mut rows = asked_and_answered(3..6);
    rows.pop();
    thread.apply_older(&cursor, page(rows, Some("c2")));
    assert_eq!(older_questions(&thread), ["q0", "q1", "q2"]);
    // A page can hold only the work of a long turn.
    let cursor = thread.request_older().unwrap();
    let answer = asked_and_answered(2..3).split_off(1);
    thread.apply_older(&cursor, page(answer, Some("c3")));
    assert_eq!(older_questions(&thread), ["q0", "q1", "q2"]);

    // A new snapshot starts over, and one of an older server lists none.
    let fresh = listed(11, 9);
    thread.apply(fresh.clone());
    assert_eq!(older_questions(&thread).len(), 10);
    let ThreadStreamItem::Snapshot { projection, .. } = fresh else {
        unreachable!();
    };
    thread.apply(ThreadStreamItem::Snapshot {
        snapshot_sequence: 0,
        projection,
        history_cursor: Some("c1".into()),
        has_more_history: true,
        questions: None,
    });
    assert!(older_questions(&thread).is_empty());
}

#[test]
fn no_question_stays_listed_once_the_last_page_is_in() {
    let mut thread = Thread::default();
    thread.apply(listed(9, 5));
    let cursor = thread.request_older().unwrap();
    // The server left the first question out of its page, as one a rewind
    // took away meanwhile.
    thread.apply_older(&cursor, page(asked_and_answered(1..6), None));
    assert!(older_questions(&thread).is_empty());
}

#[test]
fn a_listed_question_goes_with_its_run_or_when_its_row_comes_by_itself() {
    let mut thread = Thread::default();
    thread.apply(listed(9, 5));
    let (_, mut run) = first_message(&recorded_thread());
    run.id = RunId("run-4".into());
    for (status, left) in [(RunStatus::Completed, 6), (RunStatus::RolledBack, 5)] {
        run.status = status;
        let sequence = thread.sequence + 1;
        let change = ThreadChange::Run(run.clone());
        thread.apply(event(&thread, sequence, change));
        assert_eq!(older_questions(&thread).len(), left);
    }
    assert_eq!(older_questions(&thread), ["q0", "q1", "q2", "q3", "q5"]);

    // The question of the turn under way changes, as a steer that was read.
    let question = asked_and_answered(5..6).swap_remove(0).item;
    let sequence = thread.sequence + 1;
    let change = ThreadChange::TurnItem(Box::new(question));
    thread.apply(event(&thread, sequence, change));
    assert_eq!(older_questions(&thread), ["q0", "q1", "q2", "q3"]);
    assert_eq!(row_ids(&thread)[..2], ["q5", "a5"]);
}
