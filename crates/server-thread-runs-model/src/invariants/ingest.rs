//! Invariants for `turns::ingest`: an event names its entity's thread, run and node or else the
//! run's, a turn that ends cancels exactly the questions it asked that nobody can answer, a steer
//! moves its message only between pending and completed, a child thread is created once and
//! rewritten only when its title or model changes, a model option moves only from the value the
//! provider names, a native subagent's model reaches its thread only when it changes, a failed
//! turn's error item names its failure, file changes are bounded for storage, and a to-do list's
//! steps keep their order and never take a negative time.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};

use super::{CASES, Draw};
use crate::turns::ingest::{
    Input, MAX_DETAIL_STRING_BYTES, TRUNCATION_MARKER, bound_file_change, child_thread, dismissed,
    domain, ends_turn, failure_item, model_options, offered_child, steered, subagent_model,
    subagent_model_child, truncate_detail, unanswered, with_step_durations,
};
use crate::turns::selection::selections_equal;

type Record = Map<String, Value>;

const NOW: &str = "2026-12-19T09:00:00.000Z";
const INPUT: Input<'static> = Input {
    thread_id: "t1",
    run_id: Some("run1"),
    node_id: Some("root1"),
    provider_instance_id: "codex",
};

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

/// A stored thread with every field its encoder requires.
fn thread(id: &str, title: &str, selection: Value) -> Thread {
    let mut stored = record(json!({
        "createdBy": "user", "creationSource": "web", "id": id, "projectId": "p1",
        "title": title, "providerInstanceId": "codex", "modelSelection": selection,
        "runtimeMode": "full-access", "interactionMode": "default", "branch": null,
        "worktreePath": null, "pullRequests": [], "activeProviderThreadId": null,
        "forkedFrom": null, "createdAt": "2026-12-01T00:00:00.000Z", "updatedAt": NOW,
        "archivedAt": null, "settledOverride": null, "settledAt": null, "snoozedUntil": null,
        "snoozedAt": null, "lastVisitedAt": null, "deletedAt": null,
    }));
    stored.insert(
        "lineage".into(),
        json!({ "parentThreadId": null, "relationshipToParent": null, "rootThreadId": id }),
    );
    Thread(stored)
}

fn selection(model: &str) -> Value {
    json!({ "instanceId": "codex", "model": model })
}

#[test]
fn invariant_an_event_names_its_entity_or_else_the_run_it_is_ingested_for() {
    let mut draw = Draw::new(0x1A6E_0001);
    for _ in 0..CASES {
        let names: Vec<Value> = ["t9", "run9", "n9"]
            .iter()
            .map(|id| match draw.below(3) {
                0 => json!(id),
                1 => Value::Null,
                _ => json!(7),
            })
            .collect();
        let driver = *draw.pick(&[None, Some("codex")]);
        let event = json!({ "driver": driver });
        let event_of = domain(
            &INPUT,
            &event,
            "node.updated",
            Record::new(),
            (&names[0], &names[1], &names[2]),
            NOW,
        );
        let named = |at: usize| names[at].as_str().map(str::to_owned);
        assert_eq!(event_of.thread_id, named(0).unwrap_or("t1".into()));
        assert_eq!(event_of.run_id, named(1).or(Some("run1".into())));
        assert_eq!(event_of.node_id, named(2).or(Some("root1".into())));
        assert_eq!(event_of.driver.as_deref(), driver);
        assert_eq!(event_of.provider_instance_id.as_deref(), Some("codex"));
        assert_eq!(event_of.occurred_at, NOW);
    }
}

#[test]
fn invariant_a_turn_that_ends_cancels_only_the_questions_nobody_can_answer() {
    let mut draw = Draw::new(0x1A6E_0002);
    for _ in 0..CASES {
        let requests: Vec<Record> = (0..draw.below(4))
            .map(|index| {
                record(json!({ "id": format!("r{index}"), "nodeId": format!("n{index}"),
                               "responseCapability": { "type": *draw.pick(&["message", "tool", "tool"]) } }))
            })
            .collect();
        let nodes: Vec<Record> = (0..draw.below(4))
            .map(|index| record(json!({ "id": format!("n{index}"), "runId": "run1", "runtimeRequestId": format!("r{index}") })))
            .collect();
        let items: Vec<Record> = (0..draw.below(5))
            .map(|index| record(json!({ "id": format!("i{index}"), "runId": "run1", "nodeId": "n0", "requestId": format!("r{}", draw.below(6)) })))
            .collect();
        let kept: Vec<String> = (0..draw.below(3))
            .map(|_| format!("r{}", draw.below(5)))
            .collect();
        let event = json!({ "retainedRuntimeRequestIds": kept });
        let open = unanswered(requests.clone());
        // A question answered as a message is never dismissed.
        let expected_open: Vec<&Record> = requests
            .iter()
            .filter(|r| r["responseCapability"]["type"] != "message")
            .collect();
        assert_eq!(open.iter().collect::<Vec<_>>(), expected_open);
        let events = dismissed(
            &INPUT,
            &event,
            "t2",
            open.clone(),
            nodes.clone(),
            items.clone(),
            NOW,
        );
        let is_kept = |id: &Value| kept.iter().any(|k| id == k.as_str());
        let open_ids: Vec<&Value> = open.iter().map(|r| &r["id"]).collect();
        let expected: Vec<(&str, Value)> = open
            .iter()
            .filter(|r| !is_kept(&r["id"]))
            .map(|r| ("runtime-request.updated", r["id"].clone()))
            .chain(
                nodes
                    .iter()
                    .filter(|n| !is_kept(&n["runtimeRequestId"]))
                    .map(|n| ("node.updated", n["id"].clone())),
            )
            .chain(
                items
                    .iter()
                    .filter(|i| open_ids.contains(&&i["requestId"]) && !is_kept(&i["requestId"]))
                    .map(|i| ("turn-item.updated", i["id"].clone())),
            )
            .collect();
        let written: Vec<(&str, Value)> = events
            .iter()
            .map(|e| (e.kind, e.payload["id"].clone()))
            .collect();
        assert_eq!(written, expected, "{event}");
        for cancelled in &events {
            assert_eq!(cancelled.payload["status"], "cancelled");
            assert_eq!(cancelled.thread_id, "t2");
            let at = if cancelled.kind == "runtime-request.updated" {
                "resolvedAt"
            } else {
                "completedAt"
            };
            assert_eq!(cancelled.payload[at], NOW);
        }
    }
    for status in [
        "pending",
        "running",
        "waiting",
        "completed",
        "interrupted",
        "failed",
        "cancelled",
    ] {
        let ends = matches!(status, "completed" | "interrupted" | "failed" | "cancelled");
        assert_eq!(ends_turn(&json!(status)), ends, "{status}");
    }
}

#[test]
fn invariant_a_steer_moves_its_message_only_between_pending_and_completed() {
    let mut draw = Draw::new(0x1A6E_0003);
    for _ in 0..CASES {
        let current = *draw.pick(&["pending", "running", "completed", "cancelled"]);
        let reported = *draw.pick(&["pending", "completed"]);
        let kind = *draw.pick(&["user_message", "user_message", "assistant_message"]);
        let item = record(json!({ "id": "m1", "type": kind, "status": current }));
        let moved = steered(item, &json!(reported), NOW);
        let moves = kind == "user_message"
            && current != reported
            && matches!(current, "pending" | "completed");
        assert_eq!(moved.is_some(), moves, "{current} -> {reported}");
        if let Some(moved) = moved {
            assert_eq!(moved["status"], reported);
            let completed = if reported == "pending" {
                Value::Null
            } else {
                json!(NOW)
            };
            assert_eq!(moved["completedAt"], completed);
            assert_eq!(moved["updatedAt"], NOW);
        }
    }
}

#[test]
fn invariant_a_child_thread_is_created_once_and_rewritten_only_when_its_title_or_model_changes() {
    let mut draw = Draw::new(0x1A6E_0004);
    for _ in 0..CASES {
        let offered = thread(
            "c1",
            draw.pick(&["One", "Two"]),
            selection(draw.pick(&["a", "b"])),
        );
        let mut offered_json = Value::Object(offered.0.clone());
        offered_json["historyOrigin"] = Value::Null;
        let existing = match draw.below(4) {
            0 => None,
            1 => Some(Err(Unreadable)),
            _ => Some(Ok(thread(
                "c1",
                draw.pick(&["One", "Two"]),
                selection(draw.pick(&["a", "b"])),
            ))),
        };
        let event = json!({ "appThread": offered_json, "createOnly": draw.below(3) == 0 });
        let child = offered_child(&event);
        // The `null` the bridge sends for an unset origin is not stored.
        assert!(!child.contains_key("historyOrigin"));
        let written = child_thread(&INPUT, &event, child, existing.clone(), NOW);
        match existing {
            None => {
                let created = written.unwrap().unwrap();
                assert_eq!(
                    (created.kind, created.thread_id.as_str()),
                    ("thread.created", "c1")
                );
                assert_eq!(created.payload, offered.encode().unwrap());
            }
            Some(Err(_)) => assert_eq!(written.unwrap_err(), Unreadable),
            Some(Ok(existing)) => {
                let same = existing.get("title") == offered.get("title")
                    && existing.get("modelSelection") == offered.get("modelSelection");
                let written = written.unwrap();
                assert_eq!(written.is_none(), event["createOnly"] == true || same);
                if let Some(updated) = written {
                    assert_eq!(
                        (updated.kind, updated.thread_id.as_str()),
                        ("thread.metadata-updated", "c1")
                    );
                    let mut expected = existing.clone();
                    expected.set("title", offered.0["title"].clone());
                    expected.set("modelSelection", offered.0["modelSelection"].clone());
                    expected.set("updatedAt", json!(NOW));
                    assert_eq!(updated.payload, expected.encode().unwrap());
                }
            }
        }
    }
}

#[test]
fn invariant_a_model_option_moves_only_from_the_value_the_provider_names() {
    let mut draw = Draw::new(0x1A6E_0005);
    for _ in 0..CASES {
        let options: Vec<Value> = (0..draw.below(3))
            .map(
                |index| json!({ "id": format!("o{index}"), "value": *draw.pick(&["low", "high"]) }),
            )
            .collect();
        let mut current = selection("m");
        if draw.below(5) != 0 {
            current["options"] = json!(options);
        }
        let changes: Vec<Value> = (0..draw.below(3))
            .map(|_| json!({ "id": format!("o{}", draw.below(3)), "from": *draw.pick(&["low", "high"]), "to": "max" }))
            .collect();
        let instance = *draw.pick(&["codex", "claude"]);
        let event = json!({ "threadId": "t1", "instanceId": instance, "changes": changes });
        let written = model_options(&INPUT, &event, thread("t1", "One", current.clone()), NOW);
        let applies = |option: &Value| {
            changes
                .iter()
                .any(|change| change["id"] == option["id"] && change["from"] == option["value"])
        };
        let listed = current["options"].as_array().cloned().unwrap_or_default();
        assert_eq!(
            written.is_some(),
            instance == "codex" && listed.iter().any(applies),
            "{event}"
        );
        if let Some(updated) = written {
            assert_eq!(
                (updated.kind, updated.thread_id.as_str()),
                ("thread.model-selection-updated", "t1")
            );
            let moved = updated.payload["modelSelection"]["options"]
                .as_array()
                .unwrap();
            for (before, after) in listed.iter().zip(moved) {
                let value = if applies(before) {
                    json!("max")
                } else {
                    before["value"].clone()
                };
                assert_eq!(after["value"], value);
            }
        }
    }
}

#[test]
fn invariant_a_native_subagents_model_reaches_its_thread_only_when_it_changes() {
    let mut draw = Draw::new(0x1A6E_0006);
    for _ in 0..CASES {
        let mut current =
            json!({ "instanceId": "claude", "model": *draw.pick(&["opus", "sonnet"]) });
        if draw.below(2) == 0 {
            current["options"] = json!([{ "id": "effort", "value": "high" }]);
        }
        let mut subagent = record(json!({ "origin": *draw.pick(&["provider_native", "tern"]) }));
        if draw.below(4) != 0 {
            subagent.insert("childThreadId".into(), json!("c1"));
        }
        match draw.below(4) {
            0 => {
                subagent.insert("model".into(), json!(*draw.pick(&["opus", "sonnet"])));
            }
            1 => {
                subagent.insert("model".into(), Value::Null);
            }
            2 => {
                let reported =
                    json!({ "instanceId": "claude", "model": *draw.pick(&["opus", "haiku"]) });
                subagent.insert("modelSelection".into(), reported);
            }
            _ => {}
        }
        let event = json!({ "subagent": subagent });
        let reported = subagent.get("modelSelection").cloned().or_else(|| {
            subagent
                .get("model")
                .filter(|m| !m.is_null())
                .map(|m| json!({ "instanceId": "claude", "model": m }))
        });
        // Only a provider-native subagent that names a model has its child thread read.
        let child = subagent_model_child(&event);
        let reads = subagent["origin"] == "provider_native"
            && subagent.contains_key("childThreadId")
            && reported.is_some();
        assert_eq!(child, reads.then_some("c1"), "{event}");
        let Some(child) = child else { continue };
        let written = subagent_model(
            &INPUT,
            &event,
            child,
            thread("c1", "Child", current.clone()),
            NOW,
        );
        // A model alone changes only the model, on the thread's own selection.
        let (changes, reported) = match subagent.get("modelSelection") {
            Some(given) => (!selections_equal(&current, given), Some(given.clone())),
            None => (subagent["model"] != current["model"], reported),
        };
        assert_eq!(written.is_some(), changes, "{event}");
        if let Some(updated) = written {
            assert_eq!(
                (updated.kind, updated.thread_id.as_str()),
                ("thread.model-selection-updated", "c1")
            );
            assert_eq!(Some(&updated.payload["modelSelection"]), reported.as_ref());
            assert_eq!(updated.payload["updatedAt"], NOW);
        }
    }
}

#[test]
fn invariant_a_failed_turns_error_item_names_its_failure_and_its_given_id() {
    let mut draw = Draw::new(0x1A6E_0007);
    for _ in 0..CASES {
        let class = *draw.pick(&["usage_limit", "provider_error"]);
        let mut event =
            json!({ "providerTurnId": "pt1", "driver": *draw.pick(&["codex", "claude"]) });
        if draw.below(2) == 0 {
            event["failureItemId"] = json!("given");
        }
        if draw.below(2) == 0 {
            event["retryStartedAt"] = json!("2026-12-19T08:59:00.000Z");
        }
        let mut derived = 0;
        let item = failure_item(
            ("t1", "run1", "root1"),
            &event,
            json!({ "class": class }),
            |driver, native| {
                derived += 1;
                format!("{driver}/{native}")
            },
            NOW,
        );
        let derived_id = format!("{}/terminal-failure:pt1", event["driver"].as_str().unwrap());
        let id = event["failureItemId"]
            .as_str()
            .map_or(derived_id, str::to_owned);
        assert_eq!(item["id"], json!(id));
        assert_eq!(derived, usize::from(event.get("failureItemId").is_none()));
        assert_eq!(
            (item["type"].as_str(), item["status"].as_str()),
            (Some("error"), Some("failed"))
        );
        let title = if class == "usage_limit" {
            "Usage limit reached"
        } else {
            "Provider error"
        };
        assert_eq!(
            (&item["title"], &item["failure"]),
            (&json!(title), &json!({ "class": class }))
        );
        assert_eq!(
            item["startedAt"],
            event.get("retryStartedAt").cloned().unwrap_or(json!(NOW))
        );
        assert_eq!(
            (&item["completedAt"], &item["updatedAt"]),
            (&json!(NOW), &json!(NOW))
        );
    }
}

#[test]
fn invariant_a_file_change_is_bounded_for_storage_and_keeps_what_fits() {
    let mut draw = Draw::new(0x1A6E_0008);
    let pieces = ["a", "가", "😀", "\u{FFFD}", "\n"];
    for _ in 0..CASES / 10 {
        let mut long = || {
            let piece = *draw.pick(&pieces);
            piece.repeat(draw.below(MAX_DETAIL_STRING_BYTES / piece.len() * 2))
        };
        let (diff, old, other) = (long(), long(), long());
        let kind = *draw.pick(&["file_change", "file_change", "command_execution"]);
        let item = record(
            json!({ "type": kind, "diffStr": diff, "oldStr": old, "newStr": "short", "other": other }),
        );
        let bounded = bound_file_change(item.clone());
        assert_eq!(bounded["other"], item["other"]);
        for key in ["diffStr", "oldStr", "newStr"] {
            let (before, after) = (item[key].as_str().unwrap(), bounded[key].as_str().unwrap());
            if kind != "file_change" || before.len() <= MAX_DETAIL_STRING_BYTES {
                assert_eq!(before, after);
                continue;
            }
            assert!(after.len() <= MAX_DETAIL_STRING_BYTES);
            assert!(before.starts_with(after.strip_suffix(TRUNCATION_MARKER).unwrap()));
            assert_eq!(truncate_detail(before).as_deref(), Some(after));
        }
    }
}

#[test]
fn invariant_a_to_do_lists_steps_keep_their_order_and_never_take_a_negative_time() {
    let mut draw = Draw::new(0x1A6E_0009);
    let times = [
        "2026-12-19T09:00:00.000Z",
        "2026-12-19T09:00:05.000Z",
        "2026-12-19T09:01:00.000Z",
    ];
    for _ in 0..CASES {
        let mut previous: Option<Value> = None;
        // In any order: the clock may go back between two updates.
        for _ in 0..times.len() {
            let at = *draw.pick(&times);
            let steps: Vec<Value> = (0..1 + draw.below(4))
                .map(|index| {
                    json!({ "id": format!("s{index}"), "text": *draw.pick(&["x", "y"]),
                                     "status": *draw.pick(&["pending", "running", "completed"]) })
                })
                .collect();
            let timed =
                with_step_durations(record(json!({ "steps": steps })), previous.as_ref(), at);
            let written = timed["steps"].as_array().unwrap();
            assert_eq!(written.len(), steps.len());
            for (step, out) in steps.iter().zip(written) {
                assert_eq!(
                    (&out["id"], &out["text"], &out["status"]),
                    (&step["id"], &step["text"], &step["status"])
                );
                assert!(out["durationMs"].as_i64().is_none_or(|ms| ms > 0), "{out}");
                // A step under way or waiting carries its anchor, a completed one none.
                assert_eq!(
                    out.get("durationAnchorAt").is_some(),
                    step["status"] != "completed",
                    "{out}"
                );
                let prior = previous.as_ref().and_then(|p| {
                    p["steps"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|s| s["id"] == step["id"] && s["text"] == step["text"])
                        .cloned()
                });
                match prior {
                    Some(prior)
                        if prior["status"] == "completed" && step["status"] == "completed" =>
                    {
                        assert_eq!(out.get("durationMs"), prior.get("durationMs"));
                    }
                    Some(prior) if prior["status"] == "running" && step["status"] == "running" => {
                        assert_eq!(out["durationAnchorAt"], prior["durationAnchorAt"]);
                    }
                    _ => {}
                }
            }
            previous = Some(Value::Object(timed));
        }
    }
}
