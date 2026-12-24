//! The agent tools' record reads' invariants: what `getThreadRecords` refuses, when it looks up
//! its messages' first ordinals and for which, and the page `getTimelinePage` cuts.

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::projection::{Projected, Record};
use crate::records::{FIELDS, FILTERS, TimelineQuery, matches_nothing, ordinal_lookup, refusal};

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => unreachable!("options are objects"),
    }
}

#[test]
fn invariant_records_refuse_a_field_or_filter_own_mode_does_not_read() {
    let mut draw = Draw::new(0x5EED_3101);
    let values = [
        json!(null),
        json!(false),
        json!(true),
        json!([]),
        json!(["a"]),
        json!(2),
    ];
    for _ in 0..CASES {
        let fields: Vec<String> = (0..draw.below(4))
            .map(|_| {
                let known = FIELDS[draw.below(FIELDS.len())];
                draw.pick(&[known, "thread", "secrets"]).to_string()
            })
            .collect();
        let filter: Map<String, Value> = (0..draw.below(4))
            .map(|_| {
                let known = FILTERS[draw.below(FILTERS.len())];
                let key = *draw.pick(&[
                    known,
                    "omitSettledLeafNodes",
                    "omitSettledSubagentRecords",
                    "unknownFilter",
                ]);
                (key.to_owned(), draw.pick(&values).clone())
            })
            .collect();
        let expected = if fields.iter().any(|field| !FIELDS.contains(&field.as_str())) {
            Some("this record field")
        } else if filter.iter().any(|(key, value)| {
            let off = value.is_null() || *value == json!(false);
            (!FILTERS.contains(&key.as_str()) && !off)
                || (key.starts_with("omitSettled") && *value == json!(true))
        }) {
            Some("this record filter")
        } else {
            None
        };
        assert_eq!(refusal(&fields, &filter), expected, "{fields:?} {filter:?}");
    }
}

#[test]
fn invariant_an_empty_list_matches_nothing() {
    let mut draw = Draw::new(0x5EED_3102);
    for _ in 0..CASES {
        let filter = object(json!({
            "a": draw.pick(&[json!([]), json!(["x"]), json!(null), json!("")]),
            "b": draw.pick(&[json!([]), json!(["x"]), json!(null)]),
        }));
        let keys: Vec<&str> = ["a", "b", "c"]
            .into_iter()
            .filter(|_| draw.below(2) == 0)
            .collect();
        let expected = keys.iter().any(|key| filter.get(*key) == Some(&json!([])));
        assert_eq!(
            matches_nothing(&filter, &keys),
            expected,
            "{filter:?} {keys:?}"
        );
    }
}

#[test]
fn invariant_records_look_up_ordinals_only_when_their_items_do_not_order_every_message() {
    let mut draw = Draw::new(0x5EED_3103);
    let lists = [
        None,
        Some(json!([])),
        Some(json!(["user"])),
        Some(json!(["user", "assistant"])),
    ];
    for _ in 0..CASES {
        let messages: Vec<Record> = (0..draw.below(4))
            .map(|index| {
                let mut message = object(json!({ "role": draw.pick(&["user", "assistant"]) }));
                if draw.below(5) > 0 {
                    message.insert("id".into(), json!(format!("m{index}")));
                }
                message
            })
            .collect();
        let has_items = draw.below(3) > 0;
        let mut filter = Map::new();
        for key in [
            "turnItemTypes",
            "messageRoles",
            "messageIds",
            "messageRunIds",
        ] {
            if let Some(value) = draw.pick(&lists) {
                filter.insert(key.to_owned(), value.clone());
            }
        }
        let narrowing = *draw.pick(&["turnItemRunId", "turnItemNodeIds", "turnItemStatuses"]);
        match draw.below(3) {
            0 => {}
            1 => {
                filter.insert(narrowing.to_owned(), Value::Null);
            }
            _ => {
                filter.insert(narrowing.to_owned(), json!(["x"]));
            }
        }
        let lookup = ordinal_lookup(
            &messages,
            |field| has_items && field == "turnItems",
            &filter,
        );

        let narrowed = filter.get(narrowing).is_some_and(|value| !value.is_null());
        let loads = |kind: &str| {
            has_items
                && !narrowed
                && filter
                    .get("turnItemTypes")
                    .is_none_or(|types| types.as_array().unwrap().contains(&json!(kind)))
        };
        let user_only = messages.iter().all(|message| message["role"] == "user");
        let ordered = loads("user_message") && (user_only || loads("assistant_message"));
        if messages.len() < 2 || ordered {
            assert_eq!(lookup, None, "{messages:?} {filter:?}");
            continue;
        }
        let both_roles = filter.get("messageRoles").is_none_or(|roles| {
            let roles = roles.as_array().unwrap();
            roles.contains(&json!("user")) && roles.contains(&json!("assistant"))
        });
        let broad = !filter.contains_key("messageIds")
            && !filter.contains_key("messageRunIds")
            && both_roles;
        let ids: Vec<Value> = messages
            .iter()
            .filter_map(|message| message.get("id").cloned())
            .collect();
        assert_eq!(
            lookup,
            Some((!broad).then_some(ids)),
            "{messages:?} {filter:?}"
        );
    }
}

#[test]
fn invariant_a_timeline_query_refuses_an_attachment_and_reads_its_defaults() {
    let mut draw = Draw::new(0x5EED_3104);
    for _ in 0..CASES {
        let mut options = Map::new();
        for (key, values) in [
            ("attachmentId", &[json!(null), json!("a1")][..]),
            ("limit", &[json!(3), json!(-1), json!("3")][..]),
            ("afterPosition", &[json!(2), json!(1.5)][..]),
            ("beforePosition", &[json!(4), json!(null)][..]),
            ("itemId", &[json!("i1"), json!(7)][..]),
            ("view", &[json!("activity"), json!("messages")][..]),
        ] {
            if draw.below(2) == 0 {
                options.insert(key.to_owned(), draw.pick(values).clone());
            }
        }
        let query = TimelineQuery::read(&options);
        if options.get("attachmentId").is_some_and(|id| !id.is_null()) {
            assert_eq!(query, Err("a timeline page by attachment"));
            continue;
        }
        let query = query.unwrap();
        assert_eq!(
            query.limit,
            if options.get("limit") == Some(&json!(3)) {
                3
            } else {
                0
            }
        );
        assert_eq!(
            query.after,
            if options.get("afterPosition") == Some(&json!(2)) {
                2
            } else {
                -1
            }
        );
        assert_eq!(
            query.before,
            options.get("beforePosition").map(|before| before.as_i64())
        );
        assert_eq!(
            query.item_id,
            (options.get("itemId") == Some(&json!("i1"))).then_some("i1")
        );
        assert_eq!(
            query.activity,
            options.get("view") == Some(&json!("activity"))
        );
    }
}

fn rows(draw: &mut Draw) -> Vec<Projected> {
    (0..draw.below(10))
        .map(|position| Projected {
            position,
            visibility: "local",
            source_thread_id: "t".into(),
            source_item_id: format!("i{}", draw.below(6)),
            item: Arc::new(
                [(
                    "type".to_owned(),
                    json!(draw.pick(&[
                        "user_message",
                        "assistant_message",
                        "proposed_plan",
                        "reasoning"
                    ])),
                )]
                .into_iter()
                .collect(),
            ),
        })
        .collect()
}

#[test]
fn invariant_a_timeline_page_is_the_limit_of_its_view_next_to_its_cursor() {
    let mut draw = Draw::new(0x5EED_3105);
    for _ in 0..CASES {
        let visible = rows(&mut draw);
        let query = TimelineQuery {
            limit: draw.below(5),
            after: draw.below(6) as i64 - 1,
            before: *draw.pick(&[None, Some(None), Some(Some(2)), Some(Some(7))]),
            item_id: *draw.pick(&[None, None, Some("i1")]),
            activity: draw.below(2) == 0,
        };
        let selected = query.select(&visible);
        let read = selected.positions.iter().map(|&at| visible[at].clone());
        let page = selected.value(read.collect());
        assert_eq!(page["totalItems"], json!(visible.len()));
        let in_view: Vec<i64> = visible
            .iter()
            .enumerate()
            .filter(|(_, row)| match query.item_id {
                Some(id) => row.source_item_id == id,
                None => {
                    query.activity
                        || ["user_message", "assistant_message", "proposed_plan"]
                            .contains(&row.item["type"].as_str().unwrap())
                }
            })
            .map(|(position, _)| position as i64)
            .collect();
        let matching: Vec<i64> = in_view
            .iter()
            .copied()
            .filter(|position| {
                query.item_id.is_some()
                    || (*position > query.after
                        && query
                            .before
                            .flatten()
                            .is_none_or(|before| *position < before))
            })
            .collect();
        let positions: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["position"].as_i64().unwrap())
            .collect();
        let expected: Vec<i64> = match query.before {
            None => matching.iter().copied().take(query.limit).collect(),
            Some(_) => matching[matching.len().saturating_sub(query.limit)..].to_vec(),
        };
        assert_eq!(positions, expected, "{query:?}");
        for item in page["items"].as_array().unwrap() {
            let row = &visible[item["position"].as_u64().unwrap() as usize];
            assert_eq!(item["sourceItemId"], json!(row.source_item_id));
            assert_eq!(item["item"], Value::Object((*row.item).clone()));
        }
        let has_more = match query.before {
            None => matching.len() > positions.len(),
            Some(None) => false,
            Some(Some(before)) => in_view.last().is_some_and(|last| *last >= before),
        };
        assert_eq!(page["hasMore"], json!(has_more), "{query:?}");
        let start = positions.first().copied().unwrap_or(query.after + 1);
        assert_eq!(
            page["hasEarlier"],
            json!(in_view.first().is_some_and(|first| *first < start)),
            "{query:?}"
        );
    }
}
