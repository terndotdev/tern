//! Invariants for `turns::handoff`: the budget a turn leaves for history stays within its cap and
//! shrinks as the native context fills, the selected history fits its budget and keeps its order,
//! a delivery carries only what the native thread lacks and records only what it carried, a
//! recovery moves to a fresh native thread over the runs it keeps, and a run delivers the
//! handoffs meant for it, a side chat's context ahead of its prompt instead, and hands over only
//! runs that never reached the provider, on the provider thread they were on.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::handoff::recover::{
    self, Attempts, FreshThread, Missed, Reach, Recovered, RecoveryReason,
};
use crate::turns::handoff::{
    DEFAULT_HANDOFF_TOKEN_CAP, HistoricalMessage, OwnHistory, delivery_records, fit,
    handoff_budget, handoff_byte_cap, history_cost, nothing_to_deliver, select_history, token_cap,
    uncertain, undelivered,
};

const ITEMS: &[&str] = &["i0", "i1", "i2", "i3", "i4", "i5", "i6", "i7"];
const NATIVE: &[Option<&str>] = &[None, Some("n1"), Some("n2")];
const DELIVERIES: &[&str] = &["pending", "injected", "inline"];
const STRATEGIES: &[&str] = &[
    "full_thread_summary",
    "fork_delta_summary",
    "delta_since_target_last_seen",
    "manual_context",
];
const RUN_STATUSES: &[&str] = &[
    "completed",
    "failed",
    "interrupted",
    "cancelled",
    "rolled_back",
    "running",
];
const TEXTS: &[&str] = &["Continue", "", "한글 😀", "/compact", "a long request ..."];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn ids(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn message(draw: &mut Draw) -> HistoricalMessage {
    let user = draw.below(2) == 0;
    HistoricalMessage {
        role: if user { "user" } else { "assistant" }.to_owned(),
        text: draw.pick(TEXTS).repeat(1 + draw.below(400)),
        run_status: None,
        thread_id: "t1".to_owned(),
        run_id: Some(format!("r{}", draw.below(4))),
        item_id: (*draw.pick(ITEMS)).to_owned(),
        provider_thread_id: Some("pt1".to_owned()),
        status: "completed".to_owned(),
        kind: if user {
            "user_message"
        } else {
            "assistant_message"
        }
        .to_owned(),
    }
}

fn some_ids(draw: &mut Draw) -> Vec<&'static str> {
    (0..draw.below(4)).map(|_| *draw.pick(ITEMS)).collect()
}

fn handoff(draw: &mut Draw, index: usize) -> Value {
    let mut handoff = map(json!({
        "id": format!("h{index}"),
        "threadId": "t1",
        "strategy": *draw.pick(STRATEGIES),
        "status": *draw.pick(&["ready", "ready", "consumed"]),
        "targetRunId": draw.pick(&[Value::Null, json!("r1"), json!("r2")]).clone(),
        "toProviderThreadId": *draw.pick(&["pt1", "pt2"]),
        "fromProviderThreadIds": (0..draw.below(3)).map(|i| format!("pt{i}")).collect::<Vec<_>>(),
        "coveredRunOrdinals": { "from": 1, "to": 1 + draw.below(4) },
        "summaryText": "Earlier work.",
    }));
    if draw.below(3) > 0 {
        let messages: Vec<Value> = (0..draw.below(5))
            .map(|_| message(draw).to_value())
            .collect();
        handoff.insert(
            "history".into(),
            json!({
                "messages": messages,
                "coverage": "Covered runs.",
                "omittedItems": draw.below(3),
                "omittedItemIds": some_ids(draw),
            }),
        );
    }
    if draw.below(2) == 0 {
        handoff.insert(
            "delivery".into(),
            json!({
                "nativeThreadId": *draw.pick(&["n1", "n2"]),
                "status": *draw.pick(DELIVERIES),
                "itemIds": some_ids(draw),
                "omittedItemIds": some_ids(draw),
            }),
        );
    }
    Value::Object(handoff)
}

fn provider_thread(draw: &mut Draw) -> Map<String, Value> {
    let mut thread = map(json!({ "id": "pt1", "appThreadId": "t1" }));
    if let Some(native) = *draw.pick(NATIVE) {
        thread.insert(
            "nativeThreadRef".into(),
            json!({ "driver": "codex", "nativeId": native }),
        );
    }
    if draw.below(2) == 0 {
        thread.insert(
            "contextUsage".into(),
            json!({
                "usedTokens": draw.below(200_000),
                "maxTokens": 8_000 + draw.below(300_000),
                "autoCompactThreshold": draw.pick(&[Value::Null, json!(100_000)]).clone(),
            }),
        );
    }
    thread
}

fn delivered_to(handoff: &Value, native: &str) -> bool {
    handoff["delivery"]["nativeThreadId"] == native
}

#[test]
fn invariant_the_token_cap_stays_within_its_bounds() {
    let mut draw = Draw::new(0x5EED_1001);
    assert_eq!(token_cap(None), DEFAULT_HANDOFF_TOKEN_CAP);
    for _ in 0..CASES {
        let number = draw.next() as i64 % 200_000;
        let configured = match draw.below(4) {
            0 => format!(" {number} "),
            1 => number.to_string(),
            2 => format!("{number}k"),
            _ => String::new(),
        };
        let cap = token_cap(Some(&configured));
        assert!((1_024..=64_000).contains(&cap), "{configured:?}");
        match configured.trim().parse::<i64>() {
            Ok(value) => assert_eq!(cap, value.clamp(1_024, 64_000), "{configured:?}"),
            Err(_) => assert_eq!(cap, DEFAULT_HANDOFF_TOKEN_CAP, "{configured:?}"),
        }
    }
}

#[test]
fn invariant_a_handoff_budget_stays_within_its_cap_and_shrinks_as_the_context_fills() {
    let mut draw = Draw::new(0x5EED_1002);
    for _ in 0..CASES {
        let cap = token_cap(Some(&draw.below(70_000).to_string()));
        let text = draw.pick(TEXTS).repeat(draw.below(2_000));
        let attachments: Vec<Value> = (0..draw.below(3))
            .map(|_| json!({ "type": *draw.pick(&["image", "file"]) }))
            .collect();
        let window = *draw.pick(&[None, Some(32_000), Some(200_000), Some(1_000_000)]);
        let estimate = draw.below(100_000) as i64;
        let thread = provider_thread(&mut draw);
        let budget = handoff_budget(cap, &text, &attachments, &thread, estimate, window);
        assert!(budget >= 0 && budget <= handoff_byte_cap(cap), "{thread:?}");
        // More of the window in use never leaves more for history.
        let mut fuller = thread.clone();
        let used = thread
            .get("contextUsage")
            .and_then(|usage| usage["usedTokens"].as_i64());
        match used {
            Some(used) => {
                fuller["contextUsage"]["usedTokens"] = json!(used + draw.below(50_000) as i64);
                let less = handoff_budget(cap, &text, &attachments, &fuller, estimate, window);
                assert!(less <= budget, "{thread:?}");
            }
            None => {
                let more = estimate + draw.below(50_000) as i64;
                let less = handoff_budget(cap, &text, &attachments, &thread, more, window);
                assert!(less <= budget, "{thread:?}");
            }
        }
    }
}

#[test]
fn invariant_selected_history_keeps_its_order_and_fits_whenever_it_keeps_anything() {
    let mut draw = Draw::new(0x5EED_1003);
    for _ in 0..CASES {
        let messages: Vec<HistoricalMessage> =
            (0..draw.below(12)).map(|_| message(&mut draw)).collect();
        let prior_ids: Vec<String> = some_ids(&mut draw).into_iter().map(str::to_owned).collect();
        let prior = prior_ids.len() + draw.below(3);
        let budget = draw.below(40_000) as i64;
        let selected = select_history(&messages, "Covered runs.", prior, &prior_ids, budget);
        // What it keeps is a subsequence of the messages, and the rest are omitted in order.
        let mut kept = selected.messages.iter().peekable();
        let mut omitted = Vec::new();
        for message in &messages {
            if kept.peek() == Some(&message) {
                kept.next();
            } else {
                omitted.push(message.item_id.clone());
            }
        }
        assert!(kept.next().is_none(), "{messages:?} {budget}");
        assert_eq!(selected.omitted_item_ids, omitted, "{messages:?} {budget}");
        assert_eq!(
            selected.omitted_items,
            prior + messages.len() - selected.messages.len()
        );
        if !selected.messages.is_empty() {
            assert!(
                history_cost(&selected.messages, &selected.context) <= budget,
                "{messages:?} {budget}"
            );
        }
    }
}

#[test]
fn invariant_a_delivery_carries_only_what_the_native_thread_lacks() {
    let mut draw = Draw::new(0x5EED_1004);
    for _ in 0..CASES {
        let handoffs: Vec<Value> = (0..draw.below(5)).map(|i| handoff(&mut draw, i)).collect();
        let thread = provider_thread(&mut draw);
        let native = crate::turns::handoff::native_thread_id(&thread);
        let pending = undelivered(&handoffs, native);
        // With no native thread every handoff waits; with one, only those it does not have yet.
        match native {
            None => assert_eq!(pending.len(), handoffs.len()),
            Some(native) => {
                for handoff in &handoffs {
                    let has =
                        delivered_to(handoff, native) && handoff["delivery"]["status"] != "pending";
                    assert_eq!(pending.contains(&handoff), !has, "{handoff} {native}");
                }
            }
        }
        assert_eq!(
            uncertain(&pending, native),
            pending
                .iter()
                .any(|h| native.is_some_and(|n| delivered_to(h, n))
                    && h["delivery"]["status"] == "pending")
        );
        let defer = draw.below(2) == 0;
        let inject = draw.below(2) == 0;
        assert_eq!(
            nothing_to_deliver(&pending, defer, inject),
            pending.is_empty() || (defer && !inject)
        );
        if pending.is_empty() {
            continue;
        }
        let already: Vec<Value> = some_ids(&mut draw).into_iter().map(Value::from).collect();
        let budget = draw.below(64_000) as i64;
        let Some(selected) = fit(&pending, &thread, &already, budget) else {
            continue;
        };
        assert!(history_cost(&selected.messages, &selected.context) <= budget);
        let mut seen = HashSet::new();
        for message in &selected.messages {
            assert!(!already.contains(&json!(message.item_id)), "{message:?}");
            assert!(seen.insert(message.item_id.clone()), "{message:?}");
        }
        let status = *draw.pick(DELIVERIES);
        let records = delivery_records(&pending, native, status, &selected);
        assert_eq!(records.len(), pending.len());
        let carried: HashSet<&str> = selected
            .messages
            .iter()
            .map(|m| m.item_id.as_str())
            .collect();
        for (record, handoff) in records.iter().zip(&pending) {
            let Some(native) = native else {
                assert_eq!(record, *handoff);
                continue;
            };
            let delivery = &record["delivery"];
            assert_eq!(delivery["nativeThreadId"], native);
            assert_eq!(delivery["status"], status);
            let history: Vec<&str> = handoff["history"]["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["itemId"].as_str())
                .collect();
            for id in ids(&delivery["itemIds"]) {
                assert!(carried.contains(id) && history.contains(&id), "{record}");
            }
            for id in ids(&handoff["history"]["omittedItemIds"]) {
                assert!(ids(&delivery["omittedItemIds"]).contains(&id), "{record}");
            }
            for (key, value) in handoff.as_object().into_iter().flatten() {
                if key != "delivery" {
                    assert_eq!(&record[key], value, "{record}");
                }
            }
        }
    }
}

#[test]
fn invariant_a_recovery_moves_to_a_fresh_native_thread_over_the_runs_it_keeps() {
    let mut draw = Draw::new(0x5EED_1005);
    for _ in 0..CASES {
        let reason = match draw.below(3) {
            0 => RecoveryReason::NativeSessionLacksKeptTurns,
            1 => RecoveryReason::ResumeFailed {
                opens_fresh_session: true,
            },
            _ => RecoveryReason::ResumeFailed {
                opens_fresh_session: false,
            },
        };
        let thread = provider_thread(&mut draw);
        let title = draw.pick(&[Value::Null, json!("One")]).clone();
        let input = FreshThread {
            thread_id: "t1",
            title: &title,
            model_selection: &json!({ "model": "gpt-5.5" }),
            runtime_policy: &json!({}),
            provider_session_id: "s1",
            provider_thread: &thread,
            reason,
        }
        .input();
        // Only a session that was not just opened fresh is forced onto a new native thread.
        assert_eq!(
            input.get("forceNewNativeThread") == Some(&json!(true)),
            !matches!(
                reason,
                RecoveryReason::ResumeFailed {
                    opens_fresh_session: true
                }
            )
        );
        assert_eq!(
            input["existingProviderThread"]["nativeThreadRef"],
            Value::Null
        );
        assert_eq!(input.get("title").is_some(), !title.is_null());
        // A replacement on the same native thread is refused, a new or missing one is not.
        let replacement = provider_thread(&mut draw);
        let native = |thread: &Map<String, Value>| thread.get("nativeThreadRef").cloned();
        assert_eq!(
            recover::returned_existing(&replacement, &thread),
            native(&replacement).is_some() && native(&replacement) == native(&thread)
        );
        assert!(recover::marks_broken(&thread));
        let broken = recover::broken("t1", "acp", &thread, "now");
        assert!(!recover::marks_broken(&broken.payload));
        assert_eq!(broken.kind, "provider-thread.updated");
        assert_eq!(broken.thread_id, "t1");
        assert_eq!(broken.driver.as_deref(), Some("acp"));
        assert_eq!(broken.occurred_at, "now");
        assert_eq!(broken.payload["updatedAt"], "now");
        assert_eq!(broken.payload["id"], thread["id"]);

        // The kept history: runs from the boundary up to this one, never rolled back ones.
        let runs: Vec<Map<String, Value>> = (1..=draw.below(6) as i64 + 1)
            .map(|ordinal| {
                map(json!({
                    "id": format!("r{ordinal}"),
                    "ordinal": ordinal,
                    "status": *draw.pick(RUN_STATUSES),
                    "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                    "startedAt": draw.pick(&[Value::Null, json!("2026-12-02T08:00:00.000Z")]).clone(),
                    "modelSelection": { "model": format!("m{ordinal}") },
                }))
            })
            .collect();
        let run_ordinal = runs.len() as i64;
        let boundary = draw.below(run_ordinal as usize + 1) as i64;
        let items: Vec<Map<String, Value>> = (0..draw.below(10))
            .map(|i| {
                let run = draw.below(runs.len() + 1);
                let mut item = map(json!({ "id": format!("i{i}") }));
                if run > 0 {
                    item.insert("runId".into(), json!(format!("r{run}")));
                }
                item
            })
            .collect();
        for item in recover::kept_history(items, &runs, boundary, run_ordinal) {
            match item.get("runId").and_then(Value::as_str) {
                None => assert_eq!(boundary, 0),
                Some(run_id) => {
                    let run = runs.iter().find(|run| run["id"] == run_id).unwrap();
                    let ordinal = run["ordinal"].as_i64().unwrap();
                    assert!(boundary <= ordinal && ordinal < run_ordinal, "{run:?}");
                    assert_ne!(run["status"], "rolled_back");
                }
            }
        }
        let (from, to) = recover::covered(boundary, run_ordinal);
        assert!(1 <= from && from <= to);

        // The item takes the selection the provider thread last started with, and both records
        // name the handoff.
        let run = runs.last().unwrap();
        let handoff = json!({ "id": "h1", "strategy": "full_thread_summary", "summaryText": "s" });
        let recovered = Recovered {
            thread_id: "t1",
            run_id: "r",
            run,
            node_id: &json!("n1"),
            provider_thread_id: "pt1",
            from_instance: &json!("codex"),
            run_instance: &json!("claude"),
            runs: &runs,
            handoff: &handoff,
            transfer_id: json!("x1"),
            item_id: "item",
            created_at: "now",
        };
        let (item, transfer) = recovered.records();
        let previous: Vec<Value> = runs
            .iter()
            .filter(|earlier| {
                earlier["providerThreadId"] == "pt1"
                    && earlier["ordinal"].as_i64() < Some(run_ordinal)
                    && !earlier["startedAt"].is_null()
            })
            .map(|earlier| earlier["modelSelection"].clone())
            .next_back()
            .into_iter()
            .collect();
        assert_eq!(item["fromModelSelections"], json!(previous));
        assert_eq!(item["contextHandoffId"], "h1");
        assert_eq!(item["ordinal"], Value::Null);
        assert_eq!(transfer["resolution"]["contextHandoffId"], "h1");
        assert_eq!(transfer["targetRunId"], "r");

        // Its events are the run's, on the instance it runs, the handoff before its transfer.
        let [first, second] = recover::recovery_events(&recovered, transfer.clone());
        assert_eq!(first.kind, "context-handoff.updated");
        assert_eq!(first.payload, map(handoff.clone()));
        assert_eq!(second.kind, "context-transfer.updated");
        assert_eq!(second.payload, transfer);
        for event in [first, second] {
            assert_eq!(event.thread_id, "t1");
            assert_eq!(event.run_id.as_deref(), Some("r"));
            assert_eq!(event.provider_instance_id.as_deref(), Some("claude"));
            assert_eq!(event.driver, None);
            assert_eq!(event.occurred_at, "now");
        }
    }
}

#[test]
fn invariant_a_run_takes_the_ready_handoffs_meant_for_it() {
    let mut draw = Draw::new(0x5EED_1006);
    for _ in 0..CASES {
        let handoff = map(handoff(&mut draw, 0));
        let run = map(json!({
            "id": *draw.pick(&["r1", "r2"]),
            "providerThreadId": *draw.pick(&["pt1", "pt2"]),
        }));
        let any = draw.below(2) == 0;
        let reach = recover::reach(&handoff, &run, any);
        let ready = handoff["status"] == "ready";
        let target = handoff["targetRunId"].as_str();
        match reach {
            Reach::Taken => assert!(ready && target == run["id"].as_str()),
            Reach::Source(source) => {
                assert!(ready && Some(source) == target && target != run["id"].as_str());
                assert!(any || handoff["toProviderThreadId"] == run["providerThreadId"]);
            }
            Reach::Passed => assert!(
                !ready
                    || target.is_none()
                    || (!any && handoff["toProviderThreadId"] != run["providerThreadId"]),
                "{handoff:?} {run:?}"
            ),
        }
        // A delivered handoff whose sources are all kept is never pending again, and a slash
        // command defers its history to the next turn.
        let status = *draw.pick(&[
            None,
            Some("completed"),
            Some("failed"),
            Some("interrupted"),
            Some("cancelled"),
        ]);
        let text = *draw.pick(&[None, Some("/compact"), Some("hello")]);
        let kept: Vec<bool> = recover::sources(&handoff)
            .iter()
            .map(|_| draw.below(3) > 0)
            .collect();
        let pending = recover::source_pending(&handoff, status, text, &kept);
        let settled = matches!(
            handoff.get("delivery").and_then(|d| d["status"].as_str()),
            Some("injected" | "inline")
        );
        let all_kept = !kept.is_empty() && kept.iter().all(|k| *k);
        let slash = status == Some("completed")
            && !handoff.contains_key("delivery")
            && text == Some("/compact");
        let ended = matches!(status, Some("failed" | "interrupted" | "cancelled"));
        assert_eq!(
            pending,
            slash || (ended && !(settled && all_kept)),
            "{handoff:?}"
        );
    }
}

#[test]
fn invariant_a_run_hands_over_only_runs_that_never_reached_its_provider_thread() {
    let mut draw = Draw::new(0x5EED_1007);
    for _ in 0..CASES {
        let count = 1 + draw.below(6);
        let runs: Vec<Map<String, Value>> = (1..=count)
            .map(|ordinal| {
                map(json!({
                    "id": format!("r{ordinal}"),
                    "ordinal": ordinal,
                    "status": *draw.pick(RUN_STATUSES),
                    "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                    "activeAttemptId": format!("a{ordinal}"),
                }))
            })
            .collect();
        let mut turns = Vec::new();
        for ordinal in 1..=count {
            if draw.below(2) == 0 {
                turns.push(map(json!({
                    "runAttemptId": format!("a{ordinal}"),
                    "promptDropped": draw.below(2) == 0,
                })));
            }
        }
        let attempts = Attempts::of(&turns);
        let run_ordinal = 1 + draw.below(count + 1) as i64;
        let missed = recover::missed_runs(&runs, run_ordinal, Some("pt1"), &attempts);
        for run in &missed {
            let attempt = run["activeAttemptId"].as_str().unwrap();
            assert!(run["ordinal"].as_i64().unwrap() < run_ordinal);
            assert_eq!(run["providerThreadId"], "pt1");
            assert!(!attempts.delivered.contains(attempt), "{run:?}");
            assert!(
                run["status"] == "failed"
                    || run["status"] == "interrupted"
                    || (run["status"] == "cancelled" && attempts.dropped.contains(attempt)),
                "{run:?}"
            );
        }
        if missed.is_empty() {
            continue;
        }
        let (from, to) = recover::span(&missed);
        assert!(from <= to);
        let missed_ids: Vec<&str> = missed.iter().filter_map(|run| run["id"].as_str()).collect();
        let history: Vec<Map<String, Value>> = (0..draw.below(10))
            .map(|i| {
                map(json!({
                    "id": format!("i{i}"),
                    "runId": format!("r{}", 1 + draw.below(count)),
                    "type": *draw.pick(&["user_message", "assistant_message"]),
                    "attachments": [{ "type": "image", "id": format!("img{i}") }],
                }))
            })
            .collect();
        let history = recover::missed_history(history, &missed_ids);
        let covered: HashSet<String> = (0..draw.below(4)).map(|i| format!("i{i}")).collect();
        let last_prompt = draw.below(count + 1) as i64;
        let ordinal_of = |item: &Map<String, Value>| {
            item["runId"].as_str().unwrap()[1..].parse::<i64>().unwrap()
        };
        let images = history
            .iter()
            .filter(|item| item["type"] == "user_message" && ordinal_of(item) > last_prompt)
            .count();
        let handed = recover::missed(
            history.clone(),
            &covered,
            (from, to),
            runs.clone(),
            last_prompt,
        );
        assert_eq!(handed.attachments.len(), images);
        assert_eq!(handed.runs.len(), runs.len());
        for item in &handed.items {
            let id = item["id"].as_str().unwrap();
            assert!(!covered.contains(id), "{item}");
            assert!(
                missed_ids.contains(&item["runId"].as_str().unwrap()),
                "{item}"
            );
        }
    }
}

#[test]
fn invariant_delivered_items_come_from_finished_deliveries_on_this_native_thread() {
    let mut draw = Draw::new(0x5EED_1008);
    for _ in 0..CASES {
        let handoffs: Vec<Map<String, Value>> = (0..draw.below(5))
            .map(|i| map(handoff(&mut draw, i)))
            .collect();
        let thread = provider_thread(&mut draw);
        let native = crate::turns::handoff::native_thread_id(&thread);
        let expected: Vec<Value> = handoffs
            .iter()
            .filter(|h| {
                h["toProviderThreadId"] == "pt1"
                    && native.is_some_and(|n| {
                        h.get("delivery").is_some_and(|d| d["nativeThreadId"] == n)
                    })
                    && h["delivery"]["status"] != "pending"
            })
            .flat_map(|h| {
                h["delivery"]["itemIds"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(recover::delivered_item_ids(&handoffs, &thread), expected);
        // What a handoff gave the native thread, carried or omitted, is never handed over again.
        let covered = recover::covered_items(&handoffs, Some("pt1"), native);
        for id in &covered {
            assert!(handoffs.iter().any(|h| {
                h["toProviderThreadId"] == "pt1"
                    && h.get("delivery").is_some_and(|d| {
                        d["nativeThreadId"].as_str() == native
                            && d["status"] != "pending"
                            && (ids(&d["itemIds"]).contains(&id.as_str())
                                || ids(&d["omittedItemIds"]).contains(&id.as_str()))
                    })
            }));
        }
    }
}

#[test]
fn invariant_a_run_hands_its_own_provider_thread_the_history_it_covers() {
    let mut draw = Draw::new(0x5EED_1050);
    for _ in 0..CASES {
        let from = 1 + draw.below(5) as i64;
        let to = from + draw.below(5) as i64;
        let runs: Vec<Value> = (from..=to)
            .map(|ordinal| json!({ "ordinal": ordinal }))
            .collect();
        let items: Vec<Value> = some_ids(&mut draw)
            .into_iter()
            .map(|id| json!({ "id": id }))
            .collect();
        let history = OwnHistory {
            thread_id: "t1",
            run_id: "r1",
            provider_thread_id: "pt1",
            from_instance: "codex",
            to_instance: "claude",
            covered: (from, to),
            runs: &runs,
            items: &items,
            created_at: "now",
        };
        let (recovery, retry) = (history.recovery(), history.retry());
        // Only a recovery replaces the whole conversation and records a transfer for it.
        assert_eq!(recovery.transfer_type, Some("provider_resume_fallback"));
        assert_eq!(recovery.strategy, "full_thread_summary");
        assert_eq!(retry.transfer_type, None);
        assert_eq!(retry.strategy, "delta_since_target_last_seen");
        for input in [recovery, retry] {
            assert_eq!(input.thread_id, "t1");
            assert_eq!(input.source_thread_id, None);
            assert_eq!(input.target_run_id, "r1");
            assert_eq!(input.transfer_id, None);
            assert_eq!(input.from_provider_thread_ids, ["pt1"]);
            assert_eq!(input.to_provider_thread_id, "pt1");
            assert_eq!(input.from_provider_instance_id, "codex");
            assert_eq!(input.to_provider_instance_id, "claude");
            assert_eq!((input.covered_from, input.covered_to), (from, to));
            assert_eq!(input.runs, runs);
            assert_eq!(input.items, items);
            assert_eq!(input.created_at, "now");
        }
    }
}

#[test]
fn invariant_a_side_chats_context_rides_ahead_of_its_prompt_and_is_never_history_there() {
    let mut draw = Draw::new(0x5EED_1051);
    for index in 0..CASES {
        let mut handoff = map(handoff(&mut draw, index));
        if draw.below(2) == 0 {
            handoff.insert(
                "transferId".into(),
                draw.pick(&[Value::Null, json!("x1")]).clone(),
            );
        }
        let context = handoff["strategy"] == "manual_context"
            && handoff.get("transferId") == Some(&json!("x1"));
        assert_eq!(
            recover::carries_side_chat(&handoff),
            context && !handoff.contains_key("delivery"),
            "{handoff:?}"
        );
        // In any other thread the same context is a handoff like the rest.
        assert!(recover::delivers(&handoff, false));
        assert_eq!(recover::delivers(&handoff, true), !context, "{handoff:?}");
    }
}

#[test]
fn invariant_a_delivered_handoff_is_recorded_whole_on_its_run_at_the_time_it_was_written() {
    let mut draw = Draw::new(0x5EED_1052);
    for index in 0..CASES {
        let mut handoff = handoff(&mut draw, index);
        if draw.below(2) == 0 {
            handoff["updatedAt"] = json!("before");
        }
        let run = map(json!({ "id": "r1", "providerInstanceId": "codex" }));
        let event = recover::delivery_event("t1", &run, &handoff, "now");
        assert_eq!(event.kind, "context-handoff.updated");
        assert_eq!(event.thread_id, "t1");
        assert_eq!(event.run_id.as_deref(), Some("r1"));
        assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
        assert_eq!(event.occurred_at, "now");
        let mut expected = map(handoff);
        expected.insert("updatedAt".into(), json!("now"));
        assert_eq!(event.payload, expected);
    }
}

#[test]
fn invariant_missed_runs_hand_over_something_when_they_left_words_or_images() {
    for (items, attachments) in [(0, 0), (1, 0), (0, 1), (2, 2)] {
        let missed = Missed {
            items: vec![json!({ "id": "i1" }); items],
            from: 1,
            to: 1,
            runs: vec![json!({ "id": "r1" })],
            attachments: vec![json!({ "id": "a1" }); attachments],
        };
        assert_eq!(missed.is_empty(), items + attachments == 0);
    }
}
