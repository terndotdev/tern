//! Invariants for `turns::start`: a run that cannot start is settled with its attempt and root
//! node in one write, the running transition keeps the stored provider thread's identity, the
//! context usage only carries over on the same native thread, and the prompt carries what was
//! handed over ahead of the request while a native resume sends no message. An account command
//! targets the latest native conversation, reading the runs no further than it needs; a side
//! chat's context is carried by a run that continues and retired only by an unscheduled fresh
//! one; only a plain failure of a resume replaces the native session; and a session gets its
//! provider thread the cheapest way that is right, a recovery's before one it holds.

use serde_json::{Map, Value, json};
use tern_server_wire::schema::js_trim;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::turns::commands::is_compaction;
use crate::turns::domain::Domain;
use crate::turns::schemas::PROVIDER_THREAD;
use crate::turns::start::{
    COMPACTION_UNSUPPORTED, Command, CommandTarget, FailureOf, Load, McpFacts, PendingContext,
    Prompt, PromptFacts, RESUME_PROMPT, RESUME_UNSUPPORTED, RunningEvents, RunningFacts, Settle,
    SettleFacts, TurnFacts, TurnOperation, Usage, abandons_conversation, baseline_ordinal,
    carry_missed, command_settle, compacts_empty_thread, compacts_without_history,
    described_failure, empty_compaction, ensure_input, failed_start_terminal, forked_thread,
    handoff_usage, is_current, latest_measured, load, load_key, open_input, outcome_unknown,
    prompt, prompt_command_settle, resume_input, resume_unsupported, resume_unsupported_settle,
    retired_side_chat, running, running_events, runtime_policy, settle_events, start_failure,
    startable, turn_input, turn_operation, waits_in_background, windowed_usage, with_sender_note,
};

const BASE: i64 = 1_796_198_400_000;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn kinds(events: &[Domain]) -> Vec<&'static str> {
    events.iter().map(|event| event.kind).collect()
}

/// A settle a starting run can get, drawn from every way the start settles one.
fn drawn_settle(draw: &mut Draw) -> Settle {
    match draw.below(7) {
        0 => start_failure(None, "The session could not open."),
        1 => start_failure(
            Some(json!({ "class": "usage_limit", "message": "Out of quota", "code": "Q" })),
            "ignored",
        ),
        2 => empty_compaction(draw.pick(&["codex", "claude", "acpRegistry"])),
        3 => resume_unsupported_settle(json!({ "class": "provider_error", "message": "x" })),
        _ => {
            let native = *draw.pick(&[None, Some("pt-native")]);
            let target = CommandTarget {
                instance: draw.pick(&["codex", "claude"]),
                native_thread: native,
                provider_thread_id: "pt1",
            };
            let command = *draw.pick(&[
                Command::EmptyThread,
                Command::SignOutFailed("The keychain refused."),
                Command::SignedOut("  /logout \n"),
            ]);
            command_settle(target, command)
        }
    }
}

const ITEM_HEAD: [&str; 10] = [
    "id",
    "threadId",
    "runId",
    "nodeId",
    "providerThreadId",
    "providerTurnId",
    "nativeItemRef",
    "parentItemId",
    "ordinal",
    "status",
];

#[test]
fn invariant_a_run_that_cannot_start_settles_with_its_attempt_and_node_in_one_write() {
    let mut draw = Draw::new(0x5A7E_0001);
    let now = iso(BASE);
    let compaction =
        |summary: Option<&str>| json!({ "class": "validation_error", "message": summary });
    let terminal = |failure: &Value| json!({ "terminal": failure });
    let failure_of = FailureOf {
        compaction: &compaction,
        terminal: &terminal,
    };
    for _ in 0..CASES {
        let settle = drawn_settle(&mut draw);
        let started_at = draw
            .pick(&[Value::Null, json!("2026-12-01T00:00:00.000Z")])
            .clone();
        let mut run = map(json!({
            "id": "r1", "threadId": "t1", "status": "starting", "providerInstanceId": "codex",
            "startedAt": started_at,
        }));
        // A starting run always names its provider thread; a pending one has a placeholder.
        run.insert(
            "providerThreadId".into(),
            json!(draw.pick(&["pt1", "pt-pending"])),
        );
        let attempt = map(json!({ "id": "a1", "status": "pending", "startedAt": null }));
        let root_node = map(json!({ "id": "n1", "status": "pending", "startedAt": null }));
        let status = *draw.pick(&["idle", "error", "active", "not_loaded"]);
        let native = draw
            .pick(&[None, Some(Value::Null), Some(json!({ "nativeId": "x" }))])
            .clone();
        let mut provider_thread = map(json!({ "id": "pt1", "status": status }));
        if let Some(native) = native.clone() {
            provider_thread.insert("nativeThreadRef".into(), native);
        }
        let ordinal = draw.below(5) as i64 + 1;
        let facts = SettleFacts {
            item_id: "item-signal",
            thread_id: "t1",
            run_id: "r1",
            run: &run,
            attempt: &attempt,
            root_node: &root_node,
            provider_thread: &provider_thread,
            ordinal,
            now: &now,
        };
        let events = settle_events(&facts, &settle, &failure_of);

        let mut expected = vec![
            "turn-item.updated",
            "run.updated",
            "run-attempt.updated",
            "node.updated",
        ];
        if settle.provider_thread_update {
            expected.push("provider-thread.updated");
        }
        assert_eq!(kinds(&events), expected, "{settle:?}");
        let instance = settle
            .provider_instance_id
            .clone()
            .unwrap_or_else(|| "codex".to_owned());
        for event in &events {
            assert_eq!(event.thread_id, "t1");
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.node_id.as_deref(), Some("n1"));
            assert_eq!(
                event.provider_instance_id.as_deref(),
                Some(instance.as_str())
            );
            assert_eq!(event.occurred_at, now);
        }

        // The item: upstream's fixed fields, its title after them, then its own.
        let item = &events[0].payload;
        let keys: Vec<&str> = item.keys().map(String::as_str).collect();
        assert_eq!(keys[..10], ITEM_HEAD, "{keys:?}");
        assert_eq!(keys[10], "title");
        assert_eq!(item["id"], "item-signal");
        assert_eq!(item["ordinal"], ordinal);
        assert_eq!(item["status"], settle.status);
        let provider_thread_id = settle
            .item_provider_thread_id
            .clone()
            .map_or_else(|| run["providerThreadId"].clone(), Value::from);
        assert_eq!(item["providerThreadId"], provider_thread_id);

        // The run, its attempt and its node settle alike.
        for (event, before) in events[1..4].iter().zip([&run, &attempt, &root_node]) {
            assert_eq!(event.payload["status"], settle.status);
            assert_eq!(event.payload["completedAt"], json!(now));
            let started = if settle.started {
                json!(now)
            } else {
                before["startedAt"].clone()
            };
            assert_eq!(event.payload["startedAt"], started);
        }

        // Only a failed settle records a failure, on the run and on an error item.
        let run_failure = events[1].payload.get("failure");
        let own = settle.item.iter().find(|(key, _)| *key == "failure");
        match (settle.status, item["type"].as_str()) {
            ("failed", Some("compaction")) => {
                assert_eq!(run_failure, Some(&compaction(item["summary"].as_str())));
                assert!(!item.contains_key("failure"));
            }
            ("failed", _) => {
                let made = terminal(own.map_or(&Value::Null, |(_, failure)| failure));
                assert_eq!(run_failure, Some(&made));
                assert_eq!(item.get("failure"), Some(&made));
            }
            _ => assert_eq!(run_failure, None),
        }

        if settle.provider_thread_update {
            let thread = &events[4].payload;
            let expected = match (status, &native) {
                ("error", _) => "error",
                (_, None | Some(Value::Null)) => "not_loaded",
                _ => "idle",
            };
            assert_eq!(thread["status"], expected);
            assert_eq!(thread["updatedAt"], json!(now));
        }
    }
}

#[test]
fn invariant_a_start_failure_names_a_usage_limit_and_keeps_the_described_failure() {
    let described = json!({ "class": "usage_limit", "message": "Out of quota" });
    let settle = start_failure(Some(described.clone()), "the adapter's text");
    assert_eq!(settle.item[0], ("title", json!("Usage limit reached")));
    assert_eq!(settle.item[2], ("failure", described));
    let settle = start_failure(None, "the adapter's text");
    assert_eq!(settle.item[0], ("title", json!("Turn failed to start")));
    assert_eq!(
        settle.item[2].1,
        json!({ "class": "unknown", "message": "the adapter's text", "code": null, "retryable": null })
    );
    assert!(!settle.started && !settle.provider_thread_update);
}

#[test]
fn invariant_a_command_the_server_answers_is_recorded_where_it_targets() {
    let mut draw = Draw::new(0x5A7E_0002);
    for _ in 0..CASES {
        let native = *draw.pick(&[None, Some("pt-native")]);
        let instance = *draw.pick(&["codex", "claude"]);
        let target = CommandTarget {
            instance,
            native_thread: native,
            provider_thread_id: "pt1",
        };
        let text = *draw.pick(&["/logout", "  /logout  ", "\u{3000}/logout\n"]);
        for command in [
            Command::EmptyThread,
            Command::SignOutFailed("why"),
            Command::SignedOut(text),
        ] {
            let settle = command_settle(target, command);
            assert!(settle.started && settle.provider_thread_update);
            assert_eq!(settle.provider_instance_id.as_deref(), Some(instance));
            assert_eq!(
                settle.item_provider_thread_id.as_deref(),
                Some(native.unwrap_or("pt1"))
            );
            match command {
                Command::SignedOut(text) => {
                    assert_eq!(settle.status, "completed");
                    let input = settle.item.iter().find(|(key, _)| *key == "input");
                    assert_eq!(input.map(|(_, input)| input), Some(&json!(js_trim(text))));
                }
                _ => assert_eq!(settle.status, "failed"),
            }
        }
    }
    for (text, conversation) in [
        ("/compact", false),
        ("/compact", true),
        ("/logout", false),
        ("hello", false),
    ] {
        assert_eq!(
            compacts_empty_thread(text, conversation),
            is_compaction(text, &[]) && !conversation
        );
    }
}

#[test]
fn invariant_a_compaction_fails_before_start_only_when_the_session_holds_no_history() {
    let mut draw = Draw::new(0x5A7E_0003);
    for _ in 0..CASES {
        let compact = draw.below(2) == 0;
        let injects = draw.below(2) == 0;
        let native = *draw.pick(&[None, Some("n1")]);
        let handoffs: Vec<Value> = (0..draw.below(3))
            .map(|_| {
                json!({
                    "strategy": draw.pick(&["full_thread_summary", "delta_since_target_last_seen"]),
                    "delivery": {
                        "nativeThreadId": draw.pick(&[Value::Null, json!("n1"), json!("n2")]),
                        "status": draw.pick(&["pending", "delivered", "inline"]),
                    },
                })
            })
            .collect();
        let summary_missing = handoffs.iter().any(|handoff| {
            handoff["strategy"] == "full_thread_summary"
                && (native.is_none()
                    || handoff["delivery"]["nativeThreadId"].as_str() != native
                    || handoff["delivery"]["status"] == "pending")
        });
        assert_eq!(
            compacts_without_history(compact, injects, &handoffs, native),
            compact && !injects && summary_missing
        );
    }
    let settle = empty_compaction("codex");
    assert_eq!(settle.item[1], ("type", json!("compaction")));
    assert_eq!(settle.item[2], ("driver", json!("codex")));
    assert!(settle.started && settle.provider_thread_update);
}

#[test]
fn invariant_a_resume_without_native_support_fails_only_with_nothing_to_prompt() {
    for bits in 0..(1 << 7) {
        let bit = |n: u32| bits & (1 << n) != 0;
        let pending = PendingContext {
            handoffs: bit(0),
            side_chat: bit(1),
            recovery: bit(2),
            restart_note: bit(3),
            missed: bit(4),
        };
        let (resume, resumes) = (bit(5), bit(6));
        let any = bits & 0b1_1111 != 0;
        assert_eq!(pending.any(), any);
        assert_eq!(
            resume_unsupported(resume, resumes, pending),
            resume && !resumes && !any
        );
    }
    let settle = resume_unsupported_settle(json!({ "message": RESUME_UNSUPPORTED }));
    assert_eq!(settle.signal, "resume-unsupported");
    assert!(!settle.started && !settle.provider_thread_update);
}

/// A provider thread payload with each field drawn present or absent.
fn drawn_thread(draw: &mut Draw, id: &str, native: Option<&str>) -> Map<String, Value> {
    let mut thread = Map::new();
    for (key, _) in PROVIDER_THREAD {
        if draw.below(4) == 0 {
            continue;
        }
        thread.insert((*key).to_owned(), json!(format!("{id}:{key}")));
    }
    thread.insert("id".into(), json!(id));
    match native {
        Some(native) => {
            thread.insert(
                "nativeThreadRef".into(),
                json!({ "driver": "codex", "nativeId": native }),
            );
        }
        None => {
            thread.insert("nativeThreadRef".into(), Value::Null);
        }
    }
    if draw.below(2) == 0 {
        thread.insert("firstRunOrdinal".into(), Value::Null);
    }
    if draw.below(2) == 0 {
        thread.insert("forkedFrom".into(), Value::Null);
    }
    thread
}

#[test]
fn invariant_the_running_transition_keeps_the_stored_provider_threads_identity() {
    let mut draw = Draw::new(0x5A7E_0004);
    let now = iso(BASE);
    let thread = map(json!({
        "id": "t1", "runtimeMode": "full-access", "interactionMode": "plan",
    }));
    for _ in 0..CASES {
        let native = *draw.pick(&[None, Some("n1"), Some("n2")]);
        let stored_native = *draw.pick(&[None, Some("n1")]);
        // The stored thread is decoded with its defaults, so it has every field.
        let mut stored = drawn_thread(&mut draw, "pt1", stored_native);
        for (key, _) in PROVIDER_THREAD {
            stored
                .entry(*key)
                .or_insert_with(|| json!(format!("pt1:{key}")));
        }
        let loaded = drawn_thread(&mut draw, "loaded", native);
        let run = map(json!({
            "id": "r1", "ordinal": 3, "providerInstanceId": "codex", "status": "starting",
            "startedAt": draw.pick(&[Value::Null, json!("earlier")]),
        }));
        let attempt =
            map(json!({ "runId": "r1", "id": "a1", "reason": "initial", "status": "pending" }));
        let root_node = map(json!({ "id": "n1", "status": "pending" }));
        let facts = RunningFacts {
            thread: &thread,
            run: &run,
            attempt: &attempt,
            root_node: &root_node,
            stored: &stored,
            loaded: &loaded,
            driver: "codex",
            session_id: "s1",
            now: &now,
        };
        let usage = json!({ "usedTokens": draw.below(100) });
        let running = running(&facts, usage.clone());

        // The provider thread: schema order, the stored one's identity, active on this session.
        let provider_thread = &running.provider_thread;
        let order: Vec<&str> = PROVIDER_THREAD.iter().map(|(key, _)| *key).collect();
        let keys: Vec<&str> = provider_thread.keys().map(String::as_str).collect();
        let mut positions = keys
            .iter()
            .map(|key| order.iter().position(|field| field == key));
        assert!(positions.all(|position| position.is_some()), "{keys:?}");
        assert!(keys.windows(2).all(|pair| {
            order.iter().position(|field| *field == pair[0])
                < order.iter().position(|field| *field == pair[1])
        }));
        for key in ["id", "ownerNodeId", "handoffIds", "createdAt"] {
            assert_eq!(
                provider_thread[key],
                stored.get(key).cloned().unwrap_or_default()
            );
        }
        assert_eq!(provider_thread["status"], "active");
        assert_eq!(provider_thread["driver"], "codex");
        assert_eq!(provider_thread["providerSessionId"], "s1");
        assert_eq!(provider_thread["appThreadId"], "t1");
        assert_eq!(provider_thread["contextUsage"], usage);
        assert_eq!(provider_thread["updatedAt"], json!(now));
        assert_eq!(provider_thread["lastRunOrdinal"], 3);
        let first = stored
            .get("firstRunOrdinal")
            .filter(|first| !first.is_null())
            .cloned()
            .unwrap_or(json!(3));
        assert_eq!(provider_thread["firstRunOrdinal"], first);
        assert_eq!(
            provider_thread.get("nativeThreadRef"),
            loaded.get("nativeThreadRef")
        );

        // The run, its attempt and its node run; the attempt names its native thread after its id.
        assert_eq!(running.run["status"], "running");
        let started = run["startedAt"].as_str().map_or(json!(now), |at| json!(at));
        assert_eq!(running.run["startedAt"], started);
        assert_eq!(running.native_thread_id.as_deref(), native);
        let keys: Vec<&str> = running.attempt.keys().map(String::as_str).collect();
        match native {
            Some(native) => {
                let at = keys.iter().position(|key| *key == "id").unwrap_or_default();
                assert_eq!(keys.get(at + 1), Some(&"nativeThreadId"));
                assert_eq!(running.attempt["nativeThreadId"], native);
            }
            None => assert!(!running.attempt.contains_key("nativeThreadId")),
        }
        assert_eq!(running.attempt["status"], "running");
        assert_eq!(running.attempt["startedAt"], json!(now));
        assert_eq!(
            running.attempt["startedModes"],
            json!({ "runtimeMode": "full-access", "interactionMode": "plan" })
        );
        assert_eq!(running.root_node["status"], "running");
        assert_eq!(running.root_node["startedAt"], json!(now));

        // Its events: the session and thread, then what a recovery or fork shows, then the run.
        let fork = draw.below(2) == 0;
        let recovered = draw.below(2) == 0;
        let events = running_events(
            &running,
            RunningEvents {
                thread_id: "t1",
                instance_id: "codex",
                driver: "codex",
                now: &now,
                session: map(json!({ "id": "s1" })),
                fork_consumed: fork.then(|| map(json!({ "status": "consumed" }))),
                recovered_item: recovered.then(|| map(json!({ "type": "handoff" }))),
            },
        );
        let mut expected = vec!["provider-session.updated", "provider-thread.updated"];
        if recovered {
            expected.push("turn-item.updated");
        }
        if fork {
            expected.push("context-transfer.updated");
        }
        expected.extend(["run.updated", "run-attempt.updated", "node.updated"]);
        assert_eq!(kinds(&events), expected);
        for event in &events {
            assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
            assert_eq!(event.occurred_at, now);
        }
        assert_eq!(events[1].payload, running.provider_thread);
        assert!(events[..2].iter().all(|event| event.run_id.is_none()));
        assert!(
            events[2..]
                .iter()
                .all(|event| event.run_id.as_deref() == Some("r1"))
        );
    }
}

#[test]
fn invariant_a_load_key_changes_with_the_native_thread_the_model_or_the_policy() {
    let mut draw = Draw::new(0x5A7E_0005);
    for _ in 0..CASES {
        let native = *draw.pick(&[None, Some("n1"), Some("n2")]);
        let thread = drawn_thread(&mut draw, "pt1", native);
        let other = drawn_thread(&mut draw, "pt2", native);
        let model = json!({ "model": draw.pick(&["a", "b"]) });
        let policy = json!({ "cwd": draw.pick(&["/x", "/y"]) });
        let key = load_key(&thread, &model, &policy);
        // Another payload of the same native thread is the same load; without one, the id names it.
        assert_eq!(key == load_key(&other, &model, &policy), native.is_some());
        assert_ne!(key, load_key(&thread, &json!({ "model": "c" }), &policy));
        assert_ne!(key, load_key(&thread, &model, &json!({ "cwd": "/z" })));
        let mut moved = thread.clone();
        moved.insert(
            "nativeThreadRef".into(),
            json!({ "driver": "codex", "nativeId": "elsewhere" }),
        );
        assert_ne!(key, load_key(&moved, &model, &policy));
    }
}

#[test]
fn invariant_context_usage_carries_over_only_on_the_same_native_thread() {
    let mut draw = Draw::new(0x5A7E_0006);
    let selections = [json!({ "model": "a" }), json!({ "model": "b" })];
    for _ in 0..CASES {
        let stored_native = *draw.pick(&[None, Some("n1")]);
        let loaded_native = *draw.pick(&[None, Some("n1"), Some("n2")]);
        let mut stored = drawn_thread(&mut draw, "pt1", stored_native);
        let mut loaded = drawn_thread(&mut draw, "pt1", loaded_native);
        let usage = |draw: &mut Draw| {
            draw.pick(&[
                Value::Null,
                json!({ "usedTokens": 10, "maxTokens": 100 }),
                json!({ "usedTokens": 20 }),
            ])
            .clone()
        };
        stored.insert("contextUsage".into(), usage(&mut draw));
        loaded.insert("contextUsage".into(), usage(&mut draw));
        let measured = (draw.below(2) == 0).then(|| {
            (
                map(json!({ "usedTokens": 30 })),
                draw.pick(&selections).clone(),
            )
        });
        let earlier = draw.pick(&[None, Some(selections[0].clone())]).clone();
        let selection = draw.pick(&selections).clone();
        let decided = handoff_usage(
            &loaded,
            &stored,
            measured.clone(),
            earlier.clone(),
            &selection,
        );

        let thread_usage = [&loaded["contextUsage"], &stored["contextUsage"]]
            .into_iter()
            .find(|usage| !usage.is_null())
            .cloned();
        let previous = match (&measured, thread_usage) {
            (Some((usage, _)), thread_usage) => {
                let mut merged = thread_usage
                    .and_then(|usage| usage.as_object().cloned())
                    .unwrap_or_default();
                merged.extend(usage.clone());
                Some(Value::Object(merged))
            }
            (None, thread_usage) => thread_usage,
        };
        let previous_selection = measured.map(|(_, selection)| selection).or(earlier.clone());
        match (previous, loaded_native == stored_native) {
            (Some(previous), true) => match previous_selection {
                Some(previous_selection) if previous_selection != selection => {
                    assert_eq!(
                        decided,
                        Usage::Ask {
                            usage: previous,
                            previous_selection
                        }
                    );
                }
                _ => assert_eq!(decided, Usage::Carry(previous)),
            },
            _ => assert_eq!(decided, Usage::Carry(Value::Null)),
        }
    }
}

#[test]
fn invariant_usage_on_another_model_keeps_the_tokens_used_with_a_window_that_holds() {
    let mut draw = Draw::new(0x5A7E_0007);
    for _ in 0..CASES {
        let previous = json!({
            "usedTokens": draw.below(1_000),
            "maxTokens": draw.pick(&[Value::Null, json!(0), json!(-1), json!(200_000)]),
            "compactsAutomatically": true,
        });
        let answer = json!({
            "reuse": draw.below(2) == 0,
            "window": draw.pick(&[Value::Null, json!(400_000)]),
        });
        let usage = windowed_usage(&previous, &answer);
        assert_eq!(usage["usedTokens"], previous["usedTokens"]);
        assert!(usage.get("compactsAutomatically").is_none());
        let reported = (previous["maxTokens"].as_f64().unwrap_or_default() > 0.0)
            .then(|| previous["maxTokens"].clone());
        let expected = if answer["reuse"] == true {
            reported
        } else {
            Some(answer["window"].clone())
                .filter(|window| !window.is_null())
                .or(reported)
        };
        assert_eq!(usage.get("maxTokens").cloned(), expected);
    }
}

#[test]
fn invariant_the_latest_measure_is_the_first_report_of_the_latest_time() {
    let mut draw = Draw::new(0x5A7E_0008);
    for _ in 0..CASES {
        let rows: Vec<(Value, Value)> = (0..draw.below(6))
            .map(|index| {
                (
                    json!({
                        "updatedAt": draw.pick(&["", "2026-12-01", "2026-12-02", "2026-12-03"]),
                        "usedTokens": index,
                        "maxTokens": draw.pick(&[Value::Null, json!(0), json!(128)]),
                    }),
                    json!({ "modelSelection": { "model": index } }),
                )
            })
            .collect();
        let latest = latest_measured(rows.clone());
        // Upstream keeps a row only when it is newer than the one kept, so the first row is kept
        // even with an empty time.
        let mut kept: Option<&(Value, Value)> = None;
        for row in &rows {
            let at = row.0["updatedAt"].as_str().unwrap_or_default();
            if kept.is_none_or(|kept| kept.0["updatedAt"].as_str().unwrap_or_default() < at) {
                kept = Some(row);
            }
        }
        match (latest, kept) {
            (None, None) => {}
            (Some((usage, selection)), Some((row, run))) => {
                assert_eq!(usage["usedTokens"], row["usedTokens"]);
                assert_eq!(selection, run["modelSelection"]);
                let positive = row["maxTokens"].as_f64().is_some_and(|max| max > 0.0);
                assert_eq!(usage.contains_key("maxTokens"), positive);
            }
            (latest, kept) => panic!("{latest:?} against {kept:?}"),
        }
    }
}

#[test]
fn invariant_missed_images_ride_ahead_of_the_turns_own_without_repeats() {
    let mut draw = Draw::new(0x5A7E_0009);
    for _ in 0..CASES {
        let image = |draw: &mut Draw| json!({ "id": draw.pick(&["i1", "i2", "i3", "i4"]) });
        let missed: Vec<Value> = (0..draw.below(4)).map(|_| image(&mut draw)).collect();
        let own: Vec<Value> = (0..draw.below(3)).map(|_| image(&mut draw)).collect();
        let (carried, any) = carry_missed(missed.clone(), own.clone());
        assert_eq!(carried[carried.len() - own.len()..], own[..]);
        let ahead = &carried[..carried.len() - own.len()];
        assert!(ahead.iter().all(|image| !own.contains(image)));
        assert_eq!(
            ahead.len(),
            missed.iter().filter(|image| !own.contains(image)).count()
        );
        assert_eq!(any, !ahead.is_empty());
    }
}

#[test]
fn invariant_the_prompt_carries_handed_over_context_ahead_of_the_request() {
    let mut draw = Draw::new(0x5A7E_000A);
    let message = map(json!({ "id": "m1", "createdBy": "user", "creationSource": "web" }));
    let provider_thread = map(json!({ "id": "pt1" }));
    let attachments = vec![json!({ "id": "i1" })];
    for _ in 0..CASES {
        let facts = PromptFacts {
            user_text: draw.pick(&["", "Fix it", "한글 😀"]),
            delivered_context: draw.pick(&["", "Earlier turns"]),
            side_chat_context: draw.pick(&["", "Side chat"]),
            restart_note: draw.pick(&["", "Restart note"]),
            carried_missed: draw.below(2) == 0,
            resume: draw.below(2) == 0,
            slash_command: draw.below(3) == 0,
        };
        let Prompt { text, resume } = prompt(&facts);
        let inline: Vec<&str> = [
            facts.delivered_context,
            facts.side_chat_context,
            facts.restart_note,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
        let prompted = !inline.is_empty() || facts.carried_missed;
        assert_eq!(resume, facts.resume && !prompted);
        let request = if facts.resume && prompted && facts.user_text.is_empty() {
            RESUME_PROMPT
        } else {
            facts.user_text
        };
        if facts.slash_command {
            assert_eq!(text, facts.user_text);
        } else if inline.is_empty() {
            assert_eq!(text, request);
        } else {
            assert_eq!(
                text,
                format!("{}\n\nUser message:\n{request}", inline.join("\n\n"))
            );
        }

        let prompt = Prompt { text, resume };
        let input = turn_input(&TurnFacts {
            app_thread: None,
            thread_id: "t1",
            run_id: "r1",
            run_ordinal: &json!(2),
            provider_turn_ordinal: 4,
            native_thread_has_turns: draw.below(2) == 0,
            attempt_id: "a1",
            root_node_id: "n1",
            provider_thread: &provider_thread,
            message: &message,
            prompt: &prompt,
            user_text: facts.user_text,
            attachments: &attachments,
            model_selection: &json!({ "model": "a" }),
            runtime_policy: &json!({ "cwd": "/x" }),
        });
        let inline_length = prompt.text.encode_utf16().count() as i64
            - facts.user_text.encode_utf16().count() as i64;
        match prompt.text == facts.user_text {
            true => assert!(input.get("inlineContextLength").is_none()),
            false => assert_eq!(input["inlineContextLength"], inline_length),
        }
        if prompt.resume {
            assert!(input.get("message").is_none());
            assert_eq!(input["messageId"], "m1");
        } else {
            assert_eq!(input["message"]["text"], json!(prompt.text));
            assert_eq!(input["message"]["messageId"], "m1");
            assert_eq!(input["message"]["attachments"], json!(attachments));
            assert!(input.get("messageId").is_none());
        }
        assert_eq!(input["appThread"], Value::Null);
    }
}

#[test]
fn invariant_a_turn_runs_the_operation_its_session_has_or_says_why_not() {
    for bits in 0..16 {
        let bit = |n: u32| bits & (1 << n) != 0;
        let (resume, compact, compacts, resumes) = (bit(0), bit(1), bit(2), bit(3));
        let expected = match (resume, compact) {
            (true, _) if resumes => Ok(TurnOperation::ResumeTurn),
            (true, _) => Err(RESUME_UNSUPPORTED),
            (false, false) => Ok(TurnOperation::StartTurn),
            (false, true) if compacts => Ok(TurnOperation::CompactThread),
            (false, true) => Err(COMPACTION_UNSUPPORTED),
        };
        assert_eq!(turn_operation(resume, compact, compacts, resumes), expected);
    }
    for (broken, disposition) in [(true, "broken"), (false, "reusable")] {
        let failure = json!({ "class": "x" });
        let terminal = failed_start_terminal("codex", "pt1", "turn-1", 7, failure, broken);
        assert_eq!(terminal["failureItemOrdinal"], 701);
        assert_eq!(terminal["status"], "failed");
        assert_eq!(terminal["failureItemPersisted"], false);
        assert_eq!(terminal["threadDisposition"], disposition);
    }
}

#[test]
fn invariant_a_turn_that_did_not_start_keeps_its_conversation_unless_it_is_gone_or_was_just_made() {
    let mut draw = Draw::new(0x5A7E_0107);
    let plain = [
        json!({ "_tag": "ProviderAdapterTurnStartError" }),
        json!({ "_tag": "ClaudeAgentSdkQueryRunnerError" }),
        json!({ "_tag": "ProviderAdapterProtocolError", "reason": "previous_turn_active" }),
        json!({}),
    ];
    for _ in 0..CASES {
        let gone = draw.below(2) == 0;
        let mut error = if gone {
            draw.pick(&[
                json!({ "_tag": "ClaudeConversationNotFoundError" }),
                json!({ "_tag": "ProviderAdapterProtocolError", "reason": "session_lost" }),
            ])
            .clone()
        } else {
            draw.pick(&plain).clone()
        };
        for _ in 0..draw.below(4) {
            let mut wrapper = draw.pick(&plain).clone();
            wrapper["cause"] = error;
            error = wrapper;
        }
        assert_eq!(abandons_conversation(Some(&error), false), gone, "{error}");
        assert!(abandons_conversation(Some(&error), true), "{error}");
        // The provider took the fresh session and only refused what it was sent.
        error["refusedBeforePrompt"] = json!(true);
        assert_eq!(abandons_conversation(Some(&error), true), gone, "{error}");
    }
    // An adapter that stopped answering describes nothing.
    assert!(!abandons_conversation(None, false));
    assert!(abandons_conversation(None, true));
}

#[test]
fn invariant_a_sender_note_tells_who_sent_a_message_once_and_never_before_a_command() {
    let mut draw = Draw::new(0x5A7E_000B);
    for _ in 0..CASES {
        let mut message = Map::new();
        let created_by = *draw.pick(&["user", "agent"]);
        message.insert("createdBy".into(), json!(created_by));
        for (key, values) in [
            ("senderThreadId", &[None, Some("t\"2")][..]),
            ("scheduledTaskId", &[None, Some("task-1")][..]),
            ("creationSource", &[None, Some("mcp"), Some("web")][..]),
        ] {
            if let Some(value) = draw.pick(values) {
                message.insert(key.into(), json!(value));
            }
        }
        if draw.below(3) == 0 {
            message.insert(
                "linkedSender".into(),
                json!({ "threadId": "t9", "environmentId": "env-1" }),
            );
        }
        let text = *draw.pick(&["", "Do it", "/review now", "  $deploy prod", "$5 please"]);
        let noted = with_sender_note(&message, text);
        let field = |key: &str| message.get(key).and_then(Value::as_str);
        let agent = created_by == "agent";
        let notes = (agent
            && (message.contains_key("linkedSender")
                || field("senderThreadId").is_some()
                || field("creationSource") == Some("mcp")))
            || field("scheduledTaskId").is_some();
        let command =
            text.trim_start().starts_with('/') || text.trim_start().starts_with("$deploy");
        if !notes || command {
            assert_eq!(noted, text);
            continue;
        }
        assert!(noted.starts_with('['), "{noted}");
        assert_eq!(
            noted.matches("sent this").count() + noted.matches("came through").count(),
            1
        );
        if text.is_empty() {
            assert!(noted.ends_with(']'));
        } else {
            assert!(noted.ends_with(&format!("]\n\n{text}")), "{noted}");
        }
    }
}

#[test]
fn invariant_an_unanswered_request_anywhere_in_the_causes_leaves_the_outcome_unknown() {
    let mut draw = Draw::new(0x5A7E_000C);
    let marks = [
        json!({ "outcomeUnknown": true }),
        json!({ "_tag": "CodexAppServerUnresponsiveError" }),
        json!({ "name": "CodexAppServerUnresponsiveError" }),
        json!({ "name": "(CodexAppServerUnresponsiveError)" }),
    ];
    let plain = [
        json!({ "outcomeUnknown": false }),
        json!({ "_tag": "ProviderAdapterResumeThreadError" }),
        json!({ "name": "Error" }),
        json!({}),
    ];
    for _ in 0..CASES {
        let depth = draw.below(5);
        let marked = draw.below(2) == 0;
        let mut error = if marked {
            draw.pick(&marks).clone()
        } else {
            draw.pick(&plain).clone()
        };
        for _ in 0..depth {
            let mut wrapper = draw.pick(&plain).clone();
            wrapper["cause"] = error;
            error = wrapper;
        }
        assert_eq!(outcome_unknown(&error), marked);
    }
}

#[test]
fn invariant_a_fresh_run_retires_every_side_chat_context_it_carried() {
    let now = iso(BASE);
    let run = map(json!({ "id": "r1", "providerInstanceId": "codex" }));
    for count in 0..4 {
        let carried: Vec<Map<String, Value>> = (0..count)
            .map(|index| map(json!({ "id": format!("h{index}"), "status": "pending" })))
            .collect();
        let events = retired_side_chat(carried, "t1", &run, &now);
        assert_eq!(events.len(), count);
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event.kind, "context-handoff.updated");
            assert_eq!(event.payload["id"], format!("h{index}"));
            assert_eq!(event.payload["status"], "superseded");
            assert_eq!(event.payload["updatedAt"], json!(now));
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
        }
    }
}

#[test]
fn invariant_a_session_opened_again_loads_its_native_thread_unless_it_broke() {
    let mut draw = Draw::new(0x5A7E_000D);
    for _ in 0..CASES {
        let status = *draw.pick(&["idle", "error", "active"]);
        let native = *draw.pick(&[None, Some("n1")]);
        let version = draw.pick(&[Value::Null, json!(2)]).clone();
        let mut thread = drawn_thread(&mut draw, "pt1", native);
        thread.insert("status".into(), json!(status));
        thread.insert(
            "nativeMetadata".into(),
            json!({ "itemIdentityVersion": version }),
        );
        let input = open_input("t1", "s1", &json!({}), &json!({}), &thread);
        let keys: Vec<&str> = input
            .as_object()
            .map(|input| input.keys().map(String::as_str).collect())
            .unwrap_or_default();
        assert_eq!(
            keys[..4],
            [
                "threadId",
                "providerSessionId",
                "modelSelection",
                "runtimePolicy"
            ]
        );
        assert_eq!(
            input.get("initialNativeThreadId").and_then(Value::as_str),
            native.filter(|_| status != "error")
        );
        assert_eq!(
            input.get("initialProviderItemIdentityVersion"),
            (!version.is_null()).then_some(&version)
        );
    }
}

#[test]
fn invariant_an_account_command_targets_the_latest_native_conversation_and_reads_no_further() {
    let mut draw = Draw::new(0x5A7E_0101);
    let ids = ["pt0", "pt1", "pt2", "pt3"];
    for _ in 0..CASES {
        let native: Vec<(String, String)> = ids
            .iter()
            .filter(|_| draw.below(2) == 0)
            .map(|id| ((*id).to_owned(), format!("{id}-instance")))
            .collect();
        let previous: Vec<String> = (0..draw.below(5))
            .map(|_| (*draw.pick(&ids)).to_owned())
            .collect();
        let active = *draw.pick(&[None, Some("pt1"), Some("pt3")]);
        let run = *draw.pick(&ids);
        let mut read = 0;
        let (thread, instance) = crate::turns::start::command_target(
            native.clone(),
            previous.iter().inspect(|_| read += 1).cloned(),
            active,
            run,
        );
        let is_native = |id: &str| native.iter().any(|(native_id, _)| native_id == id);
        let latest = previous.iter().position(|id| is_native(id));
        // The runs are read newest first, only as far as the first native conversation.
        assert_eq!(read, latest.map_or(previous.len(), |at| at + 1));
        let wanted = latest
            .map(|at| previous[at].as_str())
            .or(active)
            .unwrap_or(run);
        let expected = native.iter().find(|(id, _)| id == wanted).cloned();
        assert_eq!(thread, expected.as_ref().map(|(id, _)| id.clone()));
        assert_eq!(instance, expected.map(|(_, instance)| instance));
    }
}

#[test]
fn invariant_a_side_chats_context_is_carried_by_a_continuing_run_and_retired_by_a_fresh_one() {
    use crate::turns::start::{SideChat, side_chat};
    let mut draw = Draw::new(0x5A7E_0102);
    for _ in 0..CASES {
        let fresh = *draw.pick(&[None, Some(false), Some(true)]);
        let mut run = map(json!({ "id": "run1" }));
        if let Some(fresh) = fresh {
            run.insert("freshContext".into(), json!(fresh));
        }
        let carried: Vec<Map<String, Value>> = (0..draw.below(3))
            .map(|index| map(json!({ "id": format!("h{index}") })))
            .collect();
        let scheduled = draw.below(2) == 0;
        let mut asked = 0;
        let decided = side_chat::<()>(&run, carried.clone(), || {
            asked += 1;
            Ok(scheduled)
        })
        .unwrap();
        let fresh = fresh == Some(true);
        // Whether a schedule started the run is asked only of a fresh run with a context.
        assert_eq!(asked, usize::from(fresh && !carried.is_empty()));
        let expected = match (fresh, carried.is_empty() || scheduled) {
            (false, _) => SideChat::Carry(carried.first().cloned()),
            (true, true) => SideChat::Carry(None),
            (true, false) => SideChat::Retire(carried.clone()),
        };
        assert_eq!(decided, expected);
    }
}

#[test]
fn invariant_a_side_chats_context_is_recorded_delivered_only_once_carried_to_a_native_thread() {
    use crate::turns::start::side_chat_delivered;
    let mut draw = Draw::new(0x5A7E_0103);
    for _ in 0..CASES {
        let context = *draw.pick(&["", "the parent's context"]);
        let handoff = (draw.below(3) != 0)
            .then(|| map(json!({ "id": "h1", "status": "pending", "extra": 1 })));
        let native = *draw.pick(&[None, Some("native-1")]);
        let running = map(
            json!({ "id": "pt2", "nativeThreadRef": native.map(|id| json!({ "nativeId": id })) }),
        );
        let delivered = side_chat_delivered(context, handoff.as_ref(), &running);
        let records = !context.is_empty() && handoff.is_some() && native.is_some();
        assert_eq!(delivered.is_some(), records);
        if let Some(delivered) = delivered {
            assert_eq!(delivered["id"], "h1");
            assert_eq!(delivered["extra"], 1);
            assert_eq!(delivered["toProviderThreadId"], "pt2");
            assert_eq!(
                delivered["delivery"],
                json!({ "nativeThreadId": "native-1", "status": "inline", "itemIds": [] })
            );
        }
    }
}

#[test]
fn invariant_only_a_plain_resume_failure_replaces_the_native_session() {
    use crate::turns::start::{ResumeFailure, recovers_resume_failure};
    let mut draw = Draw::new(0x5A7E_0104);
    for _ in 0..CASES {
        let described = (draw.below(2) == 0)
            .then(|| json!({ "class": *draw.pick(&["usage_limit", "provider_error"]) }));
        let data = match draw.below(4) {
            0 => None,
            1 => Some(json!({ "outcomeUnknown": true })),
            2 => Some(json!({ "cause": { "_tag": "CodexAppServerUnresponsiveError" } })),
            _ => Some(json!({ "_tag": "SomethingElse" })),
        };
        let failure = ResumeFailure {
            failed: draw.below(4) != 0,
            thread_in_use: draw.below(4) == 0,
            described: described.as_ref(),
            data: data.as_ref(),
        };
        let unknown = data.as_ref().is_some_and(outcome_unknown);
        let limited = described
            .as_ref()
            .is_some_and(|d| d["class"] == "usage_limit");
        assert_eq!(
            recovers_resume_failure(&failure),
            failure.failed && !failure.thread_in_use && !limited && !unknown,
            "{failure:?}"
        );
    }
}

#[test]
fn invariant_only_a_broken_native_thread_opened_anew_starts_a_fresh_session() {
    use crate::turns::start::opens_fresh_session;
    let mut draw = Draw::new(0x5A7E_0105);
    for _ in 0..CASES {
        let status = *draw.pick(&["idle", "error", "running"]);
        let native = (draw.below(2) == 0).then(|| json!({ "nativeId": "n1" }));
        let thread = map(json!({ "id": "pt1", "status": status, "nativeThreadRef": native }));
        let opened = draw.below(2) == 0;
        assert_eq!(
            opens_fresh_session(&thread, opened),
            status == "error" && native.is_some() && opened
        );
    }
}

#[test]
fn invariant_the_server_answers_only_a_persons_plain_slash_message_and_resumes_only_a_resume() {
    use crate::turns::start::{manual_resume, may_answer_itself, sent_by_person};
    let mut draw = Draw::new(0x5A7E_0106);
    for _ in 0..CASES {
        let text = format!(
            "{}{}",
            draw.pick(&["", " ", "\u{feff}", "\n\t"]),
            draw.pick(&["/logout", "hello /logout", "/", "text"])
        );
        let attachments: Vec<Value> = (0..draw.below(2)).map(|_| json!({ "id": "a" })).collect();
        assert_eq!(
            may_answer_itself(&text, &attachments),
            attachments.is_empty() && js_trim(&text).starts_with('/'),
            "{text:?}"
        );
        let mut message = map(json!({ "createdBy": *draw.pick(&["user", "agent"]) }));
        if draw.below(3) == 0 {
            message.insert("scheduledTaskId".into(), json!("task"));
        }
        assert_eq!(
            sent_by_person(&message),
            message["createdBy"] == "user" && !message.contains_key("scheduledTaskId")
        );
        let mut run = map(json!({ "id": "run1" }));
        if draw.below(2) == 0 {
            run.insert("manualContinuationOfRunId".into(), json!("run0"));
        }
        let attempt = map(json!({ "reason": *draw.pick(&["steering_restart", "user_message"]) }));
        assert_eq!(
            manual_resume(&run, &attempt),
            run.contains_key("manualContinuationOfRunId")
                && attempt["reason"] != "steering_restart"
        );
    }
}

#[test]
fn invariant_a_start_and_its_writes_are_only_for_the_run_as_it_waits_now() {
    let mut draw = Draw::new(0x5A7E_0050);
    for _ in 0..CASES {
        let status = *draw.pick(&["starting", "starting", "running", "queued", "cancelled"]);
        let thread_id = *draw.pick(&["t1", "t1", "t2"]);
        let run = map(json!({ "id": "r1", "status": status, "threadId": thread_id }));
        assert_eq!(
            startable(&run, "t1"),
            status == "starting" && thread_id == "t1"
        );

        let attempt = *draw.pick(&[None, Some("a1"), Some("a1"), Some("a2")]);
        assert_eq!(
            is_current(Some((status, attempt)), "starting", "a1"),
            status == "starting" && attempt == Some("a1")
        );
    }
    assert!(!is_current(None, "starting", "a1"));
}

#[test]
fn invariant_a_baseline_is_the_state_the_run_before_left() {
    for ordinal in 1..100_i64 {
        assert_eq!(
            baseline_ordinal(&map(json!({ "ordinal": ordinal }))),
            ordinal - 1
        );
    }
    // The first run, and one whose ordinal cannot be read, start from the scope's beginning.
    for ordinal in [json!(0), json!(-3), json!("2"), Value::Null] {
        assert_eq!(baseline_ordinal(&map(json!({ "ordinal": ordinal }))), 0);
    }
}

#[test]
fn invariant_a_session_gets_its_provider_thread_from_a_recovery_first_and_the_store_last() {
    let mut draw = Draw::new(0x5A7E_0051);
    for _ in 0..CASES {
        let recovered = (draw.below(3) == 0).then_some("fresh");
        let held = draw.below(3) == 0;
        let fork = (draw.below(3) == 0).then_some("fork");
        let native = draw
            .pick(&[Value::Null, json!({ "nativeId": "n1" })])
            .clone();
        let provider_thread = map(json!({ "id": "pt1", "nativeThreadRef": native }));
        let source = load(recovered.as_ref(), held, fork.as_ref(), &provider_thread);
        let expected = match (&recovered, held, &fork) {
            (Some(recovered), ..) => Load::Recovered(recovered),
            (None, true, _) => Load::Held,
            (None, false, Some(fork)) => Load::Fork(fork),
            (None, false, None) if native.is_null() => Load::Ensure,
            (None, false, None) => Load::Resume,
        };
        assert_eq!(source, expected);
    }
}

#[test]
fn invariant_a_session_is_told_the_thread_its_modes_and_the_folder_it_works_in() {
    let mut draw = Draw::new(0x5A7E_0052);
    for _ in 0..CASES {
        let title = draw.pick(&[Value::Null, json!("One"), json!("")]).clone();
        let thread = map(json!({
            "id": "t1",
            "title": title,
            "runtimeMode": *draw.pick(&["full-access", "approval-required"]),
            "interactionMode": *draw.pick(&["default", "plan"]),
        }));
        let policy = runtime_policy(&thread, "/w/t1");
        assert_eq!(
            policy,
            json!({
                "runtimeMode": thread["runtimeMode"],
                "interactionMode": thread["interactionMode"],
                "cwd": "/w/t1",
            })
        );
        let selection = json!({ "model": *draw.pick(&["m1", "m2"]) });
        let provider_thread = map(json!({ "id": "pt1", "nativeThreadRef": null }));
        let ensured = ensure_input(&thread, &provider_thread, "s1", &selection, &policy);
        // A thread without a title says so by leaving it out, never with a null.
        assert_eq!(
            ensured.get("title"),
            Some(&title).filter(|title| !title.is_null())
        );
        assert_eq!(ensured["providerSessionId"], "s1");
        assert_eq!(ensured["existingProviderThread"], json!(provider_thread));
        // Its status tells the adapter whether the conversation can still be resumed.
        let status = *draw.pick(&["idle", "error"]);
        let provider_thread = map(json!({ "id": "pt1", "status": status }));
        let resumed = resume_input("t1", &provider_thread, &selection, &policy);
        assert_eq!(resumed["providerThread"], json!(provider_thread));
        for input in [&ensured, &resumed] {
            assert_eq!(input["threadId"], "t1");
            assert_eq!(input["modelSelection"], selection);
            assert_eq!(input["runtimePolicy"], policy);
        }
    }
}

#[test]
fn invariant_a_fork_is_taken_only_with_its_native_conversation() {
    let forked = json!({ "id": "pt2", "nativeThreadRef": { "nativeId": "n2" } });
    assert_eq!(forked_thread(&forked), Ok(map(forked.clone())));
    for answer in [
        Value::Null,
        json!("pt2"),
        json!([]),
        json!({ "id": "pt2" }),
        json!({ "id": "pt2", "nativeThreadRef": null }),
        json!({ "id": "pt2", "nativeThreadRef": {} }),
        json!({ "id": "pt2", "nativeThreadRef": { "nativeId": null } }),
        json!({ "id": "pt2", "nativeThreadRef": { "nativeId": 2 } }),
    ] {
        assert_eq!(
            forked_thread(&answer),
            Err("Codex returned an invalid forked thread.".to_owned()),
            "{answer}"
        );
    }
}

#[test]
fn invariant_an_mcp_session_is_prepared_from_the_threads_project_overrides_and_lineage() {
    let mut draw = Draw::new(0x5A7E_0053);
    for _ in 0..CASES {
        let project = draw.pick(&[Value::Null, json!("p1")]).clone();
        let relationship = draw
            .pick(&[Value::Null, json!("subagent"), json!("fork")])
            .clone();
        let mut thread = json!({
            "projectId": project,
            "lineage": { "relationshipToParent": relationship },
        });
        let overrides = draw
            .pick(&[None, Some(Value::Null), Some(json!({ "github": false }))])
            .clone();
        if let Some(overrides) = &overrides {
            thread["toolOverrides"] = overrides.clone();
        }
        assert_eq!(
            McpFacts::of(&thread),
            McpFacts {
                project_id: project.as_str().map(str::to_owned),
                tool_overrides: overrides.filter(|overrides| !overrides.is_null()),
                subagent: relationship == "subagent",
            }
        );
        // Only a provider that says so waits for background work itself.
        let supports = draw
            .pick(&[Value::Null, json!(true), json!(false), json!("true")])
            .clone();
        assert_eq!(
            waits_in_background(&json!({ "tools": { "supportsBackgroundWait": supports } })),
            supports == true
        );
    }
    assert!(!waits_in_background(&json!({})));
}

#[test]
fn invariant_an_adapters_failure_is_described_only_by_an_object() {
    let failure = json!({ "class": "usage_limit", "message": "Out of quota" });
    assert_eq!(
        described_failure(Some(&json!({ "providerFailure": failure }))),
        Some(failure)
    );
    assert_eq!(described_failure(None), None);
    for data in [
        Value::Null,
        json!({}),
        json!({ "providerFailure": null }),
        json!({ "providerFailure": "usage_limit" }),
        json!({ "class": "usage_limit" }),
    ] {
        assert_eq!(described_failure(Some(&data)), None, "{data}");
    }
}

#[test]
fn invariant_a_prompt_command_settles_the_run_unless_the_provider_takes_it_as_a_turn() {
    for native_thread in [None, Some("n1")] {
        let target = CommandTarget {
            instance: "claude",
            native_thread,
            provider_thread_id: "pt1",
        };
        assert_eq!(prompt_command_settle(target, &Ok(false), "/logout"), None);
        assert_eq!(
            prompt_command_settle(target, &Ok(true), "/logout"),
            Some(command_settle(target, Command::SignedOut("/logout")))
        );
        assert_eq!(
            prompt_command_settle(target, &Err("No access.".to_owned()), "/logout"),
            Some(command_settle(target, Command::SignOutFailed("No access.")))
        );
    }
}
