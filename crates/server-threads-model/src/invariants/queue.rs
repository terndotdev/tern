//! Invariants for `turns::queue`: the queue starts the run it names while it is queued, else the
//! first run in delivery order that is not held; a completed run releases only the held runs
//! nobody reviews, and only as the newest run; a failure holds every queued run only on its own
//! instance and not for a request's shape; a model change applies only on the thread's instance
//! with a plan made for that run that keeps or opens its session; a run starts on the provider
//! thread it queued on, or the conversation the thread follows, and takes the thread's folder,
//! provider thread and instance along when it no longer starts where it queued; only a wake whose
//! own session is gone has nothing left to deliver; and a start writes the run, its item and its
//! provider thread in its place, with the sessions it releases detached before the turn starts.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::threads::work::BoundSession;
use crate::turns::queue::{
    FRESH_CONTEXT_DETACH_REASON, Options, PreparedSelection, Selection, Start, Starting,
    agent_message, command_id, continues, delivery_ended_run, delivery_order, drops_fork, effects,
    events, failed_run, held, held_events, holds, item, model_selection, moved, newer_runs, next,
    provider_thread, provider_thread_refusal, reads_failure, released, released_sessions, releases,
    reserves, reusable, run_ordinal, selection, starting_run, starting_thread, stranded,
    unattended,
};
use crate::turns::selection::{Plan, Transition};

const STATUSES: &[&str] = &["queued", "running", "completed", "failed", "cancelled"];
const INSTANCES: &[&str] = &["codex", "claude"];
const NOW: &str = "2026-12-19T08:00:00.000Z";

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run["ordinal"].as_i64().unwrap_or(0)
}

/// Runs with distinct ordinals in a drawn order, some queued and held, some placed in the queue.
fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    let count = draw.below(6);
    let mut ordinals: Vec<i64> = (1..=count as i64).collect();
    for index in (1..ordinals.len()).rev() {
        ordinals.swap(index, draw.below(index + 1));
    }
    ordinals
        .into_iter()
        .map(|ordinal| {
            let mut run = map(json!({
                "id": format!("r{ordinal}"),
                "ordinal": ordinal,
                "status": *draw.pick(STATUSES),
                "providerInstanceId": *draw.pick(INSTANCES),
                "startedAt": format!("2026-12-19T07:0{ordinal}:00.000Z"),
            }));
            if draw.below(2) == 0 {
                run.insert("queueHeld".into(), json!(draw.below(2) == 0));
            }
            if draw.below(2) == 0 {
                run.insert("queuePosition".into(), json!(draw.below(4)));
            }
            run
        })
        .collect()
}

fn selection_of(draw: &mut Draw) -> Value {
    json!({
        "instanceId": *draw.pick(INSTANCES),
        "model": *draw.pick(&["gpt-5.5", "gpt-5.5-mini"]),
    })
}

fn session(draw: &mut Draw, id: &str) -> BoundSession {
    BoundSession {
        id: id.to_owned(),
        driver: "codex".to_owned(),
        provider_instance_id: "codex".to_owned(),
        status: (*draw.pick(&["ready", "running", "stopped", "error"])).to_owned(),
        switches_runtime_mode: false,
        hosts_many_threads: draw.below(3) == 0,
    }
}

#[test]
fn invariant_the_queue_starts_the_named_queued_run_else_the_first_unheld_in_delivery_order() {
    let mut draw = Draw::new(0x9E0E_0001);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let key = |run: &Map<String, Value>| {
            (
                run.get("queuePosition")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(|| ordinal(run)),
                ordinal(run),
            )
        };
        let order = delivery_order(&runs);
        assert!(
            order.iter().all(|run| run["status"] == "queued"),
            "{runs:?}"
        );
        assert_eq!(
            order.len(),
            runs.iter().filter(|run| run["status"] == "queued").count()
        );
        assert!(
            order.windows(2).all(|pair| key(pair[0]) <= key(pair[1])),
            "{runs:?}"
        );

        let named = format!("r{}", draw.below(7));
        match next(&runs, Some(&named)) {
            Some(index) => {
                assert_eq!(text(&runs[index], "id"), Some(named.as_str()));
                assert_eq!(runs[index]["status"], "queued");
            }
            None => assert!(
                !runs
                    .iter()
                    .any(|run| text(run, "id") == Some(&named) && run["status"] == "queued"),
                "{runs:?}"
            ),
        }
        let unheld = order
            .iter()
            .find(|run| run.get("queueHeld") != Some(&json!(true)));
        match next(&runs, None) {
            Some(index) => {
                let chosen = &runs[index];
                assert!(std::ptr::eq(chosen, *unheld.unwrap()), "{runs:?}");
                assert_ne!(chosen.get("queueHeld"), Some(&json!(true)));
            }
            None => assert!(unheld.is_none(), "{runs:?}"),
        }
    }
}

#[test]
fn invariant_only_the_newest_run_completing_releases_and_only_unattended_holds() {
    let mut draw = Draw::new(0x9E0E_0002);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let held = held(&runs);
        assert!(
            held.iter()
                .all(|run| run["status"] == "queued" && run["queueHeld"] == true),
            "{runs:?}"
        );
        let completed = format!("r{}", draw.below(7));
        let newest =
            crate::threads::control::latest_executed(&runs).and_then(|run| text(run, "id"));
        assert_eq!(
            releases(&runs, &held, &completed),
            !held.is_empty() && newest == Some(completed.as_str()),
            "{runs:?} {completed}"
        );

        let created_by = *draw.pick(&["user", "agent", "system"]);
        let mut message = map(json!({ "id": "m1", "createdBy": created_by }));
        let scheduled = draw.below(3) == 0;
        if scheduled {
            message.insert("scheduledTaskId".into(), json!("task-1"));
        } else if draw.below(2) == 0 {
            message.insert("scheduledTaskId".into(), Value::Null);
        }
        assert_eq!(
            unattended(Some(&message)),
            created_by != "user" || scheduled,
            "{message:?}"
        );
        assert!(!unattended(None));

        for run in &held {
            let event = released(run, "t1", NOW);
            assert_eq!(event.kind, "run.updated");
            assert_eq!(event.payload["queueHeld"], false);
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            assert_eq!(event.node_id, None);
            for (key, value) in run.iter().filter(|(key, _)| *key != "queueHeld") {
                assert_eq!(&event.payload[key], value, "{run:?}");
            }
        }
    }
}

#[test]
fn invariant_a_failure_holds_every_queued_run_only_on_its_instance_and_not_for_a_requests_shape() {
    let mut draw = Draw::new(0x9E0E_0003);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let latest = crate::threads::control::latest_executed(&runs);
        let options = Options {
            latest_run_ended: draw.below(2) == 0,
            failed_run_id: (draw.below(2) == 0).then(|| format!("r{}", draw.below(7))),
            ..Options::default()
        };
        let failed = failed_run(latest, &options);
        if options.latest_run_ended {
            assert_eq!(
                failed.as_deref(),
                latest
                    .filter(|run| run["status"] == "failed")
                    .and_then(|run| text(run, "id"))
            );
        } else {
            assert_eq!(failed, options.failed_run_id);
        }
        // The root failure is read only of the newest run, when it is the failed one.
        assert_eq!(
            reads_failure(latest, failed.as_deref()),
            latest.is_some()
                && failed.is_some()
                && latest.and_then(|run| text(run, "id")) == failed.as_deref()
        );

        let class = *draw.pick(&[None, Some("validation_error"), Some("provider_error")]);
        let instance = *draw.pick(INSTANCES);
        assert_eq!(
            holds(class, latest, instance),
            class.is_some_and(|class| class != "validation_error")
                && latest.and_then(|run| text(run, "providerInstanceId")) == Some(instance)
        );
        let events = held_events(&runs, "t1", NOW);
        let queued: Vec<&Map<String, Value>> = runs
            .iter()
            .filter(|run| run["status"] == "queued")
            .collect();
        assert_eq!(events.len(), queued.len());
        for (event, run) in events.iter().zip(queued) {
            assert_eq!(event.kind, "run.updated");
            assert_eq!(event.payload["queueHeld"], true);
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            assert_eq!(
                event.provider_instance_id.as_deref(),
                Some(text(run, "providerInstanceId").unwrap_or_default())
            );
        }
    }
}

#[test]
fn invariant_a_model_change_applies_only_on_its_instance_with_a_plan_that_keeps_the_session() {
    let mut draw = Draw::new(0x9E0E_0004);
    let transitions = [
        Transition::Reuse,
        Transition::SwitchModelInSession,
        Transition::RestartAndResume,
        Transition::CreateWithHandoff,
        Transition::Reject("no".to_owned()),
    ];
    for _ in 0..CASES {
        let thread_selection = selection_of(&mut draw);
        let stored = map(json!({ "modelSelection": selection_of(&mut draw) }));
        let follows = draw.below(2) == 0;
        let model = model_selection(&thread_selection, &stored, follows);
        assert_eq!(
            model,
            if follows {
                thread_selection.clone()
            } else {
                stored["modelSelection"].clone()
            }
        );

        let plan = Plan {
            transition: draw.pick(&transitions).clone(),
            has_current: draw.below(2) == 0,
            instance_changed: draw.below(3) == 0,
            missing_adapter: None,
            release: if draw.below(3) == 0 {
                vec!["s1".to_owned()]
            } else {
                Vec::new()
            },
            applies_in_session: Vec::new(),
        };
        let prepared = (draw.below(4) != 0).then(|| PreparedSelection {
            run_id: (*draw.pick(&["r1", "r2"])).to_owned(),
            target: if draw.below(4) == 0 {
                selection_of(&mut draw)
            } else {
                model.clone()
            },
            plan: plan.clone(),
        });
        let decided = selection(&thread_selection, &model, prepared.as_ref(), "r1");
        let same = thread_selection == model;
        let matching = prepared
            .as_ref()
            .filter(|prepared| prepared.run_id == "r1" && prepared.target == model);
        match &decided {
            Selection::Unchanged => assert!(same),
            Selection::Prepare => {
                assert!(!same && thread_selection["instanceId"] == model["instanceId"]);
                assert!(matching.is_none());
            }
            Selection::Apply => {
                assert!(!same && thread_selection["instanceId"] == model["instanceId"]);
                let plan = &matching.expect("applies only a plan for this run").plan;
                assert!(match plan.transition {
                    Transition::Reuse | Transition::SwitchModelInSession => true,
                    Transition::CreateWithHandoff =>
                        !plan.instance_changed && plan.release.is_empty(),
                    _ => false,
                });
            }
            Selection::Leave(_) => assert!(
                !same
                    && (thread_selection["instanceId"] != model["instanceId"]
                        || matching.is_some())
            ),
        }
        if thread_selection["instanceId"] != model["instanceId"] {
            assert!(matches!(decided, Selection::Leave(_)));
        }
    }
}

#[test]
fn invariant_a_queued_run_starts_on_its_provider_thread_only_where_it_queued() {
    let mut draw = Draw::new(0x9E0E_0005);
    for _ in 0..CASES {
        let fresh = draw.below(2) == 0;
        let follows = draw.below(2) == 0;
        let stored_thread = (draw.below(4) != 0).then(|| map(json!({ "id": "pt-stored" })));
        let active = (draw.below(3) != 0).then(|| map(json!({ "id": "pt-active" })));
        let chosen = provider_thread(fresh, follows, stored_thread.clone(), active.clone());
        if !fresh && follows && active.is_some() {
            assert_eq!(chosen, active);
        } else {
            assert_eq!(chosen, stored_thread);
        }

        let instance = *draw.pick(INSTANCES);
        let mut thread = map(json!({
            "id": "pt-stored",
            "providerInstanceId": *draw.pick(INSTANCES),
        }));
        if draw.below(3) == 0 {
            thread.insert("firstRunOrdinal".into(), json!(2));
        }
        if draw.below(3) == 0 {
            thread.insert("nativeThreadRef".into(), json!({ "id": "n1" }));
        }
        let on_instance = thread["providerInstanceId"] == instance;
        let used = thread.contains_key("firstRunOrdinal") || thread.contains_key("nativeThreadRef");
        assert_eq!(reserves(&thread, instance), on_instance && !used);
        assert_eq!(
            provider_thread_refusal(&thread, instance).is_none(),
            on_instance
        );

        let scope_cwd = *draw.pick(&[None, Some("/w/a"), Some("/w/b")]);
        let cwd = *draw.pick(&[None, Some("/w/a"), Some("/w/b")]);
        let stored = map(json!({ "providerThreadId": *draw.pick(&["pt-stored", "pt-active"]) }));
        let attempt = *draw.pick(&[None, Some("codex"), Some("claude")]);
        assert_eq!(
            reusable(scope_cwd, cwd, &stored, &thread, attempt, instance),
            scope_cwd.is_some()
                && scope_cwd == cwd
                && stored["providerThreadId"] == "pt-stored"
                && attempt == Some(instance)
        );
    }
}

#[test]
fn invariant_a_run_its_thread_moved_away_from_takes_the_threads_place_along() {
    let mut draw = Draw::new(0x9E0E_0008);
    for _ in 0..CASES {
        let instance = *draw.pick(INSTANCES);
        let start = Start {
            thread_id: "t1",
            run_id: "r9",
            root_node_id: "n9",
            instance,
            provider_thread_id: "pt-active",
            run_ordinal: 4,
            fresh: draw.below(2) == 0,
            now: NOW,
        };
        let root = map(json!({
            "id": "n9",
            "status": "pending",
            "providerThreadId": *draw.pick(&[None, Some("pt-stored")]),
            "checkpointScopeId": *draw.pick(&[None, Some("scope-1")]),
        }));
        let attempt = map(json!({
            "id": "a9",
            "status": "pending",
            "providerInstanceId": *draw.pick(INSTANCES),
            "providerThreadId": "pt-stored",
        }));
        let written = moved(&start, root.clone(), attempt.clone(), "scope-1", "/w/b");
        assert_eq!(
            written.iter().map(|event| event.kind).collect::<Vec<_>>(),
            [
                "checkpoint-scope.created",
                "node.updated",
                "run-attempt.updated"
            ]
        );
        for event in &written {
            assert_eq!(event.run_id.as_deref(), Some("r9"));
            assert_eq!(event.node_id.as_deref(), Some("n9"));
            assert_eq!(event.provider_instance_id.as_deref(), Some(instance));
            assert_eq!(event.payload["providerThreadId"], "pt-active");
        }
        let [scope, node, moved_attempt] = &written[..] else {
            unreachable!("three events");
        };
        assert_eq!(scope.payload["id"], "scope-1");
        assert_eq!(node.payload["checkpointScopeId"], "scope-1");
        assert_eq!(moved_attempt.payload["providerInstanceId"], instance);
        for (written, stored, changed) in [
            (node, &root, ["providerThreadId", "checkpointScopeId"]),
            (
                moved_attempt,
                &attempt,
                ["providerThreadId", "providerInstanceId"],
            ),
        ] {
            for (key, value) in stored
                .iter()
                .filter(|(key, _)| !changed.contains(&key.as_str()))
            {
                assert_eq!(&written.payload[key], value, "{key}");
            }
        }
        // What it wrote is where it starts, so asking again moves nothing.
        assert!(reusable(
            text(&scope.payload, "cwd"),
            Some("/w/b"),
            &map(json!({ "providerThreadId": "pt-active" })),
            &map(json!({ "id": "pt-active" })),
            text(&moved_attempt.payload, "providerInstanceId"),
            instance,
        ));
    }
}

#[test]
fn invariant_only_a_providers_own_wake_is_stranded_and_only_away_from_its_conversation() {
    let mut draw = Draw::new(0x9E0E_0009);
    for _ in 0..CASES {
        let (created_by, source) = *draw.pick(&[
            ("agent", "provider"),
            ("agent", "mcp"),
            ("user", "web"),
            ("system", "provider"),
        ]);
        let message = map(json!({ "createdBy": created_by, "creationSource": source }));
        let stored = map(json!({ "providerThreadId": *draw.pick(&["pt-1", "pt-2"]) }));
        let conversation =
            (draw.below(4) != 0).then(|| map(json!({ "id": *draw.pick(&["pt-1", "pt-2"]) })));
        assert_eq!(
            stranded(&message, &stored, conversation.as_ref()),
            (created_by, source) == ("agent", "provider")
                && conversation
                    .as_ref()
                    .is_some_and(|conversation| conversation["id"] != stored["providerThreadId"]),
            "{message:?} {stored:?} {conversation:?}"
        );
    }
}

#[test]
fn invariant_a_run_that_others_started_ahead_of_goes_after_every_run() {
    let mut draw = Draw::new(0x9E0E_0006);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let Some(stored) = runs.get(draw.below(runs.len().max(1))) else {
            continue;
        };
        let newer = newer_runs(&runs, stored);
        for run in &runs {
            let id = text(run, "id").unwrap();
            assert_eq!(
                newer.contains(&id),
                run["status"] != "queued" && ordinal(run) > ordinal(stored),
                "{runs:?}"
            );
        }
        assert_eq!(run_ordinal(&runs, stored, false), ordinal(stored));
        let ahead = run_ordinal(&runs, stored, true);
        assert!(runs.iter().all(|run| ordinal(run) < ahead), "{runs:?}");
    }
}

#[test]
fn invariant_a_start_writes_its_records_in_place_and_detaches_before_the_turn_starts() {
    let mut draw = Draw::new(0x9E0E_0007);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let fresh = draw.below(2) == 0;
        let start = Start {
            thread_id: "t1",
            run_id: "r9",
            root_node_id: "n9",
            instance: "codex",
            provider_thread_id: "pt-1",
            run_ordinal: 1 + draw.below(9) as i64,
            fresh,
            now: NOW,
        };

        // The provider thread keeps its session and first run, and is loaded again.
        let mut thread = map(json!({
            "id": "pt-1",
            "status": *draw.pick(&["idle", "error", "running"]),
        }));
        if draw.below(2) == 0 {
            thread.insert("providerSessionId".into(), json!("s-kept"));
        }
        if draw.below(2) == 0 {
            thread.insert("firstRunOrdinal".into(), json!(1));
        }
        let mut made = 0;
        let starting = starting_thread(&start, &thread, || {
            made += 1;
            "s-new".to_owned()
        });
        assert_eq!(made, usize::from(!thread.contains_key("providerSessionId")));
        assert_eq!(
            starting["providerSessionId"],
            thread
                .get("providerSessionId")
                .cloned()
                .unwrap_or(json!("s-new"))
        );
        assert_eq!(
            starting["status"],
            if thread["status"] == "error" {
                "error"
            } else {
                "not_loaded"
            }
        );
        assert_eq!(
            starting["firstRunOrdinal"],
            thread
                .get("firstRunOrdinal")
                .cloned()
                .unwrap_or(json!(start.run_ordinal))
        );
        assert_eq!(starting["lastRunOrdinal"], start.run_ordinal);
        assert_eq!(starting["id"], "pt-1");

        // The item is the message, at the run's place, fresh only when the run is.
        let mut message = map(json!({
            "id": "m1",
            "createdBy": *draw.pick(&["user", "agent"]),
            "creationSource": *draw.pick(&["web", "mcp"]),
            "text": "hello",
            "attachments": [],
        }));
        if draw.below(3) == 0 {
            message.insert("senderThreadId".into(), json!("t0"));
        }
        if draw.below(3) == 0 {
            message.insert("notification".into(), json!({ "notice": "woke" }));
        }
        let delegated = (draw.below(4) == 0).then(|| map(json!({ "delegated": "done" })));
        let switch = if draw.below(2) == 0 {
            json!({ "from": "a" })
        } else {
            Value::Null
        };
        let item = item(
            &start,
            "item-m1",
            &message,
            switch.clone(),
            delegated.as_ref(),
        );
        assert_eq!(item["id"], "item-m1");
        assert_eq!(item["ordinal"], start.run_ordinal * 100);
        assert_eq!(item["runId"], "r9");
        assert_eq!(item["nodeId"], "n9");
        assert_eq!(item["providerThreadId"], "pt-1");
        assert_eq!(item.get("freshContext"), fresh.then_some(&json!(true)));
        let notified = message.contains_key("notification") || delegated.is_some();
        assert_eq!(
            item["type"],
            if notified {
                "notification"
            } else {
                "user_message"
            }
        );
        if notified {
            assert!(!item.contains_key("text") && !item.contains_key("modelSwitch"));
        } else {
            assert_eq!(item["text"], "hello");
            assert_eq!(
                item.get("modelSwitch"),
                (!switch.is_null()).then_some(&switch)
            );
            assert_eq!(item.get("senderThreadId"), message.get("senderThreadId"));
        }
        if let Some(delegated) = &delegated {
            assert_eq!(item["delegated"], delegated["delegated"]);
        }

        // A held run never drains on its own, and nothing ended drains nothing.
        let mut stored = map(json!({ "id": "r9", "ordinal": 1, "status": "queued" }));
        if draw.below(3) == 0 {
            stored.insert("queueHeld".into(), json!(true));
        }
        if draw.below(4) == 0 {
            stored.insert("restartContinuationOfRunId".into(), json!("r1"));
        }
        let options = Options {
            latest_run_ended: draw.below(2) == 0,
            ended_run_id: (draw.below(2) == 0).then(|| "r1".to_owned()),
            ..Options::default()
        };
        let ended = delivery_ended_run(&runs, &stored, &options);
        if stored.get("queueHeld") == Some(&json!(true)) {
            assert_eq!(ended, None);
        } else if options.latest_run_ended {
            assert_eq!(
                ended.as_deref(),
                crate::threads::control::latest_executed(&runs).and_then(|run| text(run, "id"))
            );
        } else {
            assert_eq!(ended, options.ended_run_id);
        }
        assert_eq!(
            agent_message(&message),
            message["createdBy"] == "agent"
                && message["creationSource"] == "mcp"
                && message.contains_key("senderThreadId")
        );
        let continued = continues(&message, &stored);
        assert_eq!(
            continued,
            message.contains_key("notification")
                || stored.contains_key("restartContinuationOfRunId")
        );

        // The run starts out of the queue, counting its work from the run before only when it
        // continues that work.
        let model = json!({ "instanceId": "codex", "model": "gpt-5.5" });
        let started = starting_run(&start, &stored, &model, &runs, continued);
        assert_eq!(started["status"], "starting");
        assert_eq!(started["queuePosition"], Value::Null);
        assert_eq!(started["startedAt"], Value::Null);
        assert_eq!(started["ordinal"], start.run_ordinal);
        assert_eq!(started["providerThreadId"], "pt-1");
        assert_eq!(started["modelSelection"], model);
        assert_eq!(
            started.get("workStartedAt").cloned(),
            if continued {
                crate::turns::intake::previous_work_started_at(&runs)
            } else {
                None
            }
        );

        let scheduled = draw.below(3) == 0;
        let mut sent = message.clone();
        sent.remove("notification");
        if scheduled {
            sent.insert("scheduledTaskId".into(), json!("task-1"));
        }
        assert_eq!(drops_fork(fresh, &sent), fresh && !scheduled);

        // The sessions it releases are the active one alone, still up and hosting only this
        // thread, unless the run starts on it.
        let bound: Vec<BoundSession> = (0..draw.below(4))
            .map(|index| session(&mut draw, &format!("s{index}")))
            .collect();
        let active = *draw.pick(&[None, Some("s0"), Some("s1")]);
        let new_session = *draw.pick(&[None, Some("s0"), Some("s-new")]);
        let released = released_sessions(bound.clone(), active, new_session);
        for session in &bound {
            let kept = released.iter().any(|released| released.id == session.id);
            assert_eq!(
                kept,
                Some(session.id.as_str()) == active
                    && Some(session.id.as_str()) != new_session
                    && session.status != "stopped"
                    && session.status != "error"
                    && !session.hosts_many_threads
            );
        }

        // The events come in order, and the turn starts after every detach.
        let transfer =
            (draw.below(2) == 0).then(|| map(json!({ "id": "x1", "status": "pending" })));
        let with_selection = draw.below(2) == 0;
        let selection_event = with_selection.then(|| crate::turns::domain::Domain {
            kind: "thread.model-selection-updated",
            ..Default::default()
        });
        let along = (draw.below(2) == 0).then(|| crate::turns::domain::Domain {
            kind: "node.updated",
            ..Default::default()
        });
        let written = events(
            &start,
            selection_event,
            transfer.as_ref(),
            &released,
            Starting {
                moved: along.iter().cloned().collect(),
                provider_thread: starting.clone(),
                item: item.clone(),
                run: started.clone(),
            },
        );
        let mut kinds = Vec::new();
        if with_selection {
            kinds.push("thread.model-selection-updated");
        }
        if transfer.is_some() {
            kinds.push("context-transfer.updated");
        }
        kinds.extend(released.iter().map(|_| "provider-session.detached"));
        kinds.extend(along.iter().map(|event| event.kind));
        kinds.extend([
            "provider-thread.updated",
            "turn-item.updated",
            "run.updated",
        ]);
        assert_eq!(
            written.iter().map(|event| event.kind).collect::<Vec<_>>(),
            kinds
        );
        if let Some(event) = written
            .iter()
            .find(|event| event.kind == "context-transfer.updated")
        {
            assert_eq!(event.payload["status"], "superseded");
            assert_eq!(event.run_id.as_deref(), Some("r9"));
        }
        for event in written
            .iter()
            .filter(|event| event.kind == "provider-session.detached")
        {
            assert_eq!(event.payload["reason"], FRESH_CONTEXT_DETACH_REASON);
        }
        let last = &written[written.len() - 3..];
        assert_eq!(last[0].payload, starting);
        assert_eq!(last[1].payload, item);
        assert_eq!(last[2].payload, started);
        assert!(
            last[1..]
                .iter()
                .all(|event| event.node_id.as_deref() == Some("n9"))
        );

        let command = command_id("r9");
        let effects = effects(&command, "r9", &released, "event-1");
        assert_eq!(effects.len(), released.len() + 1);
        for (effect, session) in effects.iter().zip(&released) {
            assert_eq!(effect.request["type"], "provider-session.detach");
            assert_eq!(effect.request["providerSessionId"], session.id.as_str());
        }
        let turn = effects.last().unwrap();
        assert_eq!(
            turn.request,
            json!({ "type": "provider-turn.start", "runId": "r9" })
        );
        assert_eq!(
            turn.id,
            "effect:command:system:start-queued:r9:provider-turn.start:r9:event-1"
        );
    }
}
