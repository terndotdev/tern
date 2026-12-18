//! Thread search's ranking invariants: one hit per thread and which one, the times it reads,
//! the use boost and its decay, the picks that last, the threads' order, and the agent's search
//! over titles and the message hits it keeps room for.

use std::collections::HashMap;

use serde_json::{Value, json};
use tern_server_wire::schema::js_trim;

use super::{CASES, Draw};
use crate::search::matcher::Matcher;
use crate::search::query::fold_search_query;
use crate::search::rank::{
    Hit, MESSAGE_PREFIX, Opens, PICK_PREFIX_MIN_LENGTH, PICK_WINDOW_MS, Row,
    SEARCH_RECENCY_HALF_LIFE_MS, Subject, USE_BOOST_LIMIT, best_per_thread, decay, id, iso_millis,
    newer, picked_at, rank, source, usage_boost,
};
use crate::search::snippet::readable;
use crate::search::text::units;
use crate::search::threads::{Candidate, combine, metadata};

const QUERY: &str = "parser";

/// Messages that match `QUERY` at a word, inside a word, twice or not at all.
const TEXTS: &[&str] = &[
    "parser",
    "the parser broke",
    "parsers everywhere",
    "a reparser",
    "Parser parser",
    "PARSER",
    "nothing here",
    "pars er",
    "**parser** in markup",
];

/// Times in `toISOString`'s form, sorting as their text does, and none.
const TIMES: &[Option<&str>] = &[
    None,
    Some("2026-01-01T00:00:00.000Z"),
    Some("2026-01-01T00:00:00.001Z"),
    Some("2026-03-04T12:30:00.000Z"),
    Some("2026-12-18T09:00:00.000Z"),
];

const NOW: f64 = 1_800_000_000_000.0;

fn rows(draw: &mut Draw) -> Vec<Row> {
    (0..draw.below(12))
        .map(|index| Row {
            message_id: format!("m{index}"),
            thread_id: format!("t{}", draw.below(4)),
            project_id: "p".to_owned(),
            source: (*draw.pick(&["user", "assistant"])).to_owned(),
            text: (*draw.pick(TEXTS)).to_owned(),
            created_at: draw.pick(TIMES).map(str::to_owned),
        })
        .collect()
}

#[test]
fn invariant_a_search_keeps_one_hit_per_thread_in_the_order_threads_first_matched() {
    let matcher = Matcher::new(QUERY).unwrap();
    let mut draw = Draw::new(0x5EA1_0001);
    for _ in 0..CASES {
        let rows = rows(&mut draw);
        let mut expected: Vec<&str> = Vec::new();
        for row in &rows {
            let text = readable(&row.text);
            let graded = matcher.grade(&text, &units(&text)).unwrap().is_some();
            if graded && !expected.contains(&row.thread_id.as_str()) {
                expected.push(&row.thread_id);
            }
        }
        let best = best_per_thread(rows.clone(), &matcher).unwrap();
        let threads: Vec<&str> = best.iter().map(|hit| hit.row.thread_id.as_str()).collect();
        assert_eq!(threads, expected, "{rows:?}");
    }
}

#[test]
fn invariant_a_threads_hit_is_its_best_match_by_the_user_and_newest_and_counts_its_ties() {
    let matcher = Matcher::new(QUERY).unwrap();
    let mut draw = Draw::new(0x5EA1_0002);
    for _ in 0..CASES {
        let rows = rows(&mut draw);
        let graded: Vec<(&Row, f64)> = rows
            .iter()
            .filter_map(|row| {
                let text = readable(&row.text);
                let found = matcher.grade(&text, &units(&text)).unwrap()?;
                Some((row, found.quality))
            })
            .collect();
        for hit in best_per_thread(rows.clone(), &matcher).unwrap() {
            let thread: Vec<&(&Row, f64)> = graded
                .iter()
                .filter(|(row, _)| row.thread_id == hit.row.thread_id)
                .collect();
            let best = thread
                .iter()
                .map(|(_, quality)| *quality)
                .fold(f64::MIN, f64::max);
            let top: Vec<&Row> = thread
                .iter()
                .filter(|(_, quality)| *quality == best)
                .map(|(row, _)| *row)
                .collect();
            let by_user: Vec<&Row> = top
                .iter()
                .copied()
                .filter(|row| row.source == "user")
                .collect();
            let preferred = if by_user.is_empty() { &top } else { &by_user };
            let newest = preferred
                .iter()
                .map(|row| row.created_at.clone().unwrap_or_default())
                .max()
                .unwrap();
            let chosen = preferred
                .iter()
                .find(|row| row.created_at.clone().unwrap_or_default() == newest)
                .unwrap();
            assert_eq!(hit.row.message_id, chosen.message_id, "{rows:?}");
            assert_eq!(hit.quality, best, "{rows:?}");
            assert_eq!(hit.hits, top.len() as u64, "{rows:?}");
        }
    }
}

#[test]
fn invariant_a_time_is_read_only_in_to_iso_string_form() {
    let mut draw = Draw::new(0x5EA1_0003);
    for _ in 0..CASES {
        let millis = (draw.next() % 4_000_000_000_000) as i64;
        let time = jiff::Timestamp::from_millisecond(millis).unwrap();
        let iso = time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        assert_eq!(iso_millis(&iso), Ok(millis as f64), "{iso}");
        for other in [
            time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            time.strftime("%Y-%m-%dT%H:%M:%S%.3f+00:00").to_string(),
            iso.to_lowercase(),
            format!(" {iso}"),
        ] {
            if other != iso {
                assert!(iso_millis(&other).is_err(), "{other}");
            }
        }
    }
    let mut rows = vec![Row {
        message_id: "m".to_owned(),
        thread_id: "t".to_owned(),
        project_id: "p".to_owned(),
        source: "user".to_owned(),
        text: QUERY.to_owned(),
        created_at: Some("2026-01-01T00:00:00Z".to_owned()),
    }];
    let matcher = Matcher::new(QUERY).unwrap();
    assert!(best_per_thread(rows.clone(), &matcher).is_err());
    rows[0].text = "nothing".to_owned();
    assert!(best_per_thread(rows, &matcher).unwrap().is_empty());
}

#[test]
fn invariant_a_hit_names_trimmed_ids_and_only_a_user_or_an_assistant() {
    let mut draw = Draw::new(0x5EA1_000B);
    for _ in 0..CASES {
        let text = draw
            .pick(&[
                None,
                Some(""),
                Some(" "),
                Some("t1"),
                Some(" t1\n"),
                Some("\u{a0}a b"),
            ])
            .map(str::to_owned);
        let trimmed = text.as_deref().map(js_trim).filter(|text| !text.is_empty());
        assert_eq!(id(text.clone()).ok().as_deref(), trimmed, "{text:?}");
        let role = draw
            .pick(&[
                None,
                Some("user"),
                Some("assistant"),
                Some("system"),
                Some("User"),
                Some(""),
            ])
            .map(str::to_owned);
        let known = matches!(role.as_deref(), Some("user" | "assistant"));
        assert_eq!(source(role.clone()).ok(), role.filter(|_| known));
    }
}

#[test]
fn invariant_a_subject_reads_only_opens_the_schema_takes_and_refuses_other_times() {
    let mut draw = Draw::new(0x5EA1_000C);
    for _ in 0..CASES {
        let score = *draw.pick(&[-1.0, 0.0, 2.5]);
        let picks = draw.below(5);
        let opens = draw.pick(&[None, Some("not json"), Some("{}"), Some("opens")]).map(|kind| {
            if kind == "opens" {
                json!({
                    "openedAt": NOW,
                    "score": score,
                    "picks": (0..picks).map(|_| json!({ "query": "pa", "at": NOW })).collect::<Vec<_>>(),
                })
                .to_string()
            } else {
                kind.to_owned()
            }
        });
        let readable = opens
            .as_deref()
            .is_some_and(|text| text.starts_with('{') && text != "{}")
            && score >= 0.0
            && picks <= 3;
        let time = draw.pick(TIMES).map(str::to_owned);
        let subject = Subject::read(opens.clone(), time.clone()).unwrap();
        assert_eq!(subject.opens.is_some(), readable, "{opens:?}");
        assert_eq!(
            subject.activity_at,
            time.as_deref().map(|time| iso_millis(time).unwrap()),
            "{time:?}"
        );
        assert!(Subject::read(opens, Some("2026-01-01T00:00:00Z".to_owned())).is_err());
    }
}

#[test]
fn invariant_a_match_sends_its_row_and_a_whole_quality_as_an_integer() {
    let matcher = Matcher::new(QUERY).unwrap();
    let mut draw = Draw::new(0x5EA1_000D);
    for _ in 0..CASES {
        let rows = rows(&mut draw);
        for hit in best_per_thread(rows.clone(), &matcher).unwrap() {
            let (row, quality, hits) = (hit.row.clone(), hit.quality, hit.hits);
            let entry = hit.entry().unwrap();
            assert_eq!(entry["threadId"], row.thread_id, "{rows:?}");
            assert_eq!(entry["messageId"], row.message_id, "{rows:?}");
            assert_eq!(entry["source"], row.source, "{rows:?}");
            assert_eq!(entry["messageCreatedAt"], json!(row.created_at), "{rows:?}");
            assert_eq!(entry["hits"], hits, "{rows:?}");
            assert_eq!(entry["quality"].as_f64(), Some(quality), "{rows:?}");
            assert_eq!(
                entry["quality"].is_i64(),
                quality.fract() == 0.0,
                "{rows:?}"
            );
            assert!(
                entry["snippet"]
                    .as_str()
                    .is_some_and(|snippet| !snippet.is_empty())
            );
        }
    }
}

fn subject(draw: &mut Draw) -> Subject {
    let age = |draw: &mut Draw| (draw.below(80) as f64 - 10.0) * 24.0 * 60.0 * 60.0 * 1000.0;
    let activity_at = (draw.below(3) > 0).then(|| NOW - age(draw));
    let opens = (draw.below(3) > 0).then(|| Opens {
        opened_at: NOW - age(draw),
        score: draw.below(40) as f64 / 4.0,
        picks: (0..draw.below(4))
            .map(|_| {
                (
                    units(draw.pick(&["pa", "par", "pars", "parser", "parsers", "x", "parsér"])),
                    NOW - age(draw),
                )
            })
            .collect(),
    });
    Subject { activity_at, opens }
}

#[test]
fn invariant_decay_halves_every_half_life_and_is_whole_for_no_age() {
    let mut draw = Draw::new(0x5EA1_0004);
    for _ in 0..CASES {
        let age = draw.below(1_000_000) as f64 * 10_000.0;
        assert_eq!(decay(-age), 1.0, "{age}");
        let later = decay(age + SEARCH_RECENCY_HALF_LIFE_MS);
        assert!((later * 2.0 - decay(age)).abs() <= 1e-12, "{age}");
        assert!(decay(age) <= 1.0 && decay(age) > 0.0, "{age}");
    }
}

#[test]
fn invariant_the_use_boost_stays_within_its_bounds_and_grows_with_recent_use() {
    let mut draw = Draw::new(0x5EA1_0005);
    for _ in 0..CASES {
        let subject = subject(&mut draw);
        let boost = usage_boost(&subject, NOW);
        assert!((1.0..=USE_BOOST_LIMIT).contains(&boost), "{subject:?}");
        let mut sooner = subject.clone();
        sooner.activity_at = Some(subject.activity_at.unwrap_or(0.0).max(NOW - 1000.0));
        assert!(usage_boost(&sooner, NOW) >= boost, "{subject:?}");
        if let Some(opens) = &subject.opens {
            let mut more = subject.clone();
            more.opens = Some(Opens {
                score: opens.score + 1.0,
                ..opens.clone()
            });
            assert!(usage_boost(&more, NOW) >= boost, "{subject:?}");
        }
    }
}

#[test]
fn invariant_a_pick_lasts_its_window_and_an_exact_pick_wins_over_a_longer_one() {
    let mut draw = Draw::new(0x5EA1_0006);
    for _ in 0..CASES {
        let subject = subject(&mut draw);
        let picked = units(draw.pick(&["pa", "par", "pars", "parser", "x"]));
        let live: Vec<&(Vec<u16>, f64)> = subject
            .opens
            .iter()
            .flat_map(|opens| &opens.picks)
            .filter(|(_, at)| NOW - at <= PICK_WINDOW_MS)
            .collect();
        let latest = |same: &dyn Fn(&[u16]) -> bool| {
            live.iter()
                .filter(|(query, _)| same(query))
                .map(|(_, at)| *at)
                .reduce(f64::max)
        };
        let exact = latest(&|query| query == picked.as_slice());
        let longer = latest(&|query| {
            query == picked.as_slice()
                || (picked.len() >= PICK_PREFIX_MIN_LENGTH && query.starts_with(&picked))
        });
        assert_eq!(
            picked_at(&subject, &picked, NOW),
            exact.or(longer).unwrap_or(0.0),
            "{subject:?} {picked:?}"
        );
    }
}

fn hits(draw: &mut Draw) -> Vec<Hit> {
    (0..draw.below(10))
        .map(|index| Hit {
            row: Row {
                message_id: format!("m{index}"),
                thread_id: format!("t{index}"),
                project_id: "p".to_owned(),
                source: "user".to_owned(),
                text: QUERY.to_owned(),
                created_at: draw.pick(TIMES).map(str::to_owned),
            },
            text: units(QUERY),
            quality: *draw.pick(&[0.3, 0.5, MESSAGE_PREFIX, 1.0, 1.25]),
            offset: 0,
            hits: 1 + draw.below(3) as u64,
        })
        .collect()
}

#[test]
fn invariant_ranking_puts_word_matches_first_then_picks_closer_matches_use_and_newer_messages() {
    let mut draw = Draw::new(0x5EA1_0007);
    let picked = units(QUERY);
    for _ in 0..CASES {
        let hits = hits(&mut draw);
        let mut subjects = HashMap::new();
        for hit in &hits {
            if draw.below(5) > 0 {
                subjects.insert(hit.row.thread_id.clone(), subject(&mut draw));
            }
        }
        let use_picks = draw.below(2) == 0;
        let ranked = rank(hits.clone(), &subjects, QUERY, NOW, use_picks);
        let mut expected: Vec<&str> = hits
            .iter()
            .filter(|hit| subjects.contains_key(&hit.row.thread_id))
            .map(|hit| hit.row.message_id.as_str())
            .collect();
        let mut got: Vec<&str> = ranked
            .iter()
            .map(|hit| hit.row.message_id.as_str())
            .collect();
        expected.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, expected, "{hits:?}");
        let key = |hit: &Hit| {
            let subject = &subjects[&hit.row.thread_id];
            let pick = if use_picks {
                picked_at(subject, &picked, NOW)
            } else {
                0.0
            };
            let weight = 1.0 + (1.0 + hit.hits as f64).log2();
            (
                hit.quality >= MESSAGE_PREFIX,
                pick,
                hit.quality,
                weight * usage_boost(subject, NOW),
            )
        };
        let order = |hit: &Hit| {
            hits.iter()
                .position(|other| other.row.message_id == hit.row.message_id)
                .unwrap()
        };
        for pair in ranked.windows(2) {
            let (first, second) = (key(&pair[0]), key(&pair[1]));
            let first_ahead = (first.0, first.1, first.2, first.3)
                .partial_cmp(&(second.0, second.1, second.2, second.3))
                .unwrap();
            assert!(first_ahead.is_ge(), "{hits:?} {subjects:?}");
            if first_ahead.is_eq() {
                let time = newer(&pair[0].row.created_at, &pair[1].row.created_at);
                assert!(time.is_le(), "{hits:?} {subjects:?}");
                if time.is_eq() {
                    assert!(order(&pair[0]) < order(&pair[1]), "{hits:?}");
                }
            }
        }
    }
}

const FIELDS: &[&str] = &[
    "Parser",
    "parser",
    "the parser fix",
    "parsers",
    "lexer",
    "",
    "feature/parser",
    "Pärser",
];

fn pull_request(draw: &mut Draw) -> Value {
    json!({
        "number": draw.below(4) + 1,
        "repository": draw.pick(&["o/r", "parser"]),
        "url": draw.pick(&["https://github.com/o/r/pull/1", "PARSER"]),
        "snapshot": { "title": draw.pick(FIELDS) },
        "source": draw.pick(&["linked", "stack-dismissed"]),
    })
}

fn candidates(draw: &mut Draw) -> Vec<Candidate> {
    (0..draw.below(8))
        .map(|index| Candidate {
            id: format!("t{}", draw.below(6) + index * 10),
            project_id: "p".to_owned(),
            title: (*draw.pick(FIELDS)).to_owned(),
            branch: draw
                .pick(&[None, Some("parser"), Some("main")])
                .map(str::to_owned),
            project_title: (*draw.pick(FIELDS)).to_owned(),
            pull_requests: (0..draw.below(3))
                .map(|_| {
                    if draw.below(3) == 0 {
                        Value::Null
                    } else {
                        pull_request(draw)
                    }
                })
                .collect(),
            updated_at: draw.pick(TIMES).unwrap_or("").to_owned(),
        })
        .collect()
}

#[test]
fn invariant_a_title_counts_more_than_a_branch_or_pull_request_and_a_project_least() {
    let matcher = Matcher::new(QUERY).unwrap();
    let folded = fold_search_query(QUERY);
    let mut draw = Draw::new(0x5EA1_0008);
    for _ in 0..CASES {
        for candidate in candidates(&mut draw) {
            let score = candidate.score(&folded, &matcher);
            assert!(score.is_none_or(|score| score <= 2.0), "{candidate:?}");
            if fold_search_query(&candidate.title) == folded {
                assert_eq!(score, Some(2.0), "{candidate:?}");
            }
            let mut dismissed = candidate.clone();
            dismissed.pull_requests.push(json!({
                "number": 1, "url": QUERY, "repository": "o/r",
                "snapshot": { "title": QUERY }, "source": "stack-dismissed",
            }));
            assert_eq!(dismissed.score(&folded, &matcher), score, "{candidate:?}");
            let mut untitled = candidate.clone();
            untitled.title = String::new();
            assert!(
                untitled
                    .score(&folded, &matcher)
                    .is_none_or(|score| score <= 2.0 * 0.65),
                "{candidate:?}"
            );
            untitled.branch = None;
            untitled.pull_requests.clear();
            assert!(
                untitled
                    .score(&folded, &matcher)
                    .is_none_or(|score| score <= 2.0 * 0.35),
                "{candidate:?}"
            );
        }
    }
}

#[test]
fn invariant_metadata_matches_are_best_first_then_newest_then_by_id() {
    let matcher = Matcher::new(QUERY).unwrap();
    let folded = fold_search_query(QUERY);
    let mut draw = Draw::new(0x5EA1_0009);
    for _ in 0..CASES {
        let candidates = candidates(&mut draw);
        let ranked = metadata(&candidates, &folded, &matcher);
        let matching = candidates
            .iter()
            .filter(|candidate| candidate.score(&folded, &matcher).is_some())
            .count();
        assert_eq!(ranked.len(), matching, "{candidates:?}");
        for pair in ranked.windows(2) {
            let ((left, left_score), (right, right_score)) = (&pair[0], &pair[1]);
            assert!(
                (-left_score, std::cmp::Reverse(&left.updated_at), &left.id)
                    <= (
                        -right_score,
                        std::cmp::Reverse(&right.updated_at),
                        &right.id
                    ),
                "{candidates:?}"
            );
        }
    }
}

#[test]
fn invariant_message_hits_keep_at_most_a_fifth_of_the_answer_after_the_titles() {
    let matcher = Matcher::new(QUERY).unwrap();
    let folded = fold_search_query(QUERY);
    let mut draw = Draw::new(0x5EA1_000A);
    for _ in 0..CASES {
        let candidates = candidates(&mut draw);
        let ranked = metadata(&candidates, &folded, &matcher);
        let titles: Vec<String> = ranked.iter().map(|(row, _)| row.id.clone()).collect();
        let hits: Vec<Value> = (0..draw.below(12))
            .map(|_| {
                let thread = match candidates.get(draw.below(candidates.len() + 2)) {
                    Some(candidate) => candidate.id.clone(),
                    None => "unknown".to_owned(),
                };
                json!({ "threadId": thread, "source": "user", "snippet": "s", "messageCreatedAt": null })
            })
            .collect();
        let known: Vec<String> = hits
            .iter()
            .filter(|hit| candidates.iter().any(|row| row.id == hit["threadId"]))
            .map(|hit| hit["threadId"].as_str().unwrap().to_owned())
            .collect();
        let limit = 1 + draw.below(30);
        let answer = combine(&candidates, ranked, hits.clone(), limit);
        let reserved = known.len().min(limit / 5);
        let title_count = titles.len().min(limit - reserved);
        assert_eq!(
            answer.len(),
            (title_count + known.len()).min(limit),
            "{hits:?}"
        );
        for (entry, id) in answer.iter().zip(&titles[..title_count]) {
            assert_eq!(entry["threadId"], **id, "{hits:?}");
            assert_eq!(entry["source"], "title", "{hits:?}");
        }
        for (entry, id) in answer[title_count..].iter().zip(&known) {
            assert_eq!(entry["threadId"], **id, "{hits:?}");
            assert_eq!(entry["source"], "user", "{hits:?}");
        }
    }
}
