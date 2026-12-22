//! What the shell stream decides: the payload it reads, when a resume can be replayed and what
//! it reads to know, and the project shells it sends for what enrichment knows of them.

use std::cell::Cell as Flag;

use serde_json::{Map, Value, json};

use super::{CASES, Draw, project};
use crate::enrich::{Available, Change};
use crate::shell::project::Project;
use crate::shell::stream::{Input, Stop, can_resume, found_identities, known_shells, refreshed};

fn projects(draw: &mut Draw) -> Vec<Project> {
    (0..draw.below(5))
        .map(|id| crate::shell::project::project(&project::row(draw, id)).unwrap())
        .collect()
}

fn available(draw: &mut Draw, unsure: usize) -> Available {
    if draw.below(unsure) == 0 {
        return Available::Unsure;
    }
    Available::Known {
        identity: draw
            .pick(&[
                Value::Null,
                json!({ "canonicalKey": "a" }),
                json!({ "canonicalKey": "b" }),
            ])
            .clone(),
        resolved: draw.below(2) == 0,
    }
}

#[test]
fn invariant_a_payload_is_read_only_with_every_field_the_schema_takes() {
    const MAX_SAFE: i64 = 9_007_199_254_740_991;
    let mut draw = Draw::new(0x57_01);
    for _ in 0..CASES {
        let mut payload = Map::new();
        let mut valid = true;
        let mut expected = Input {
            after_sequence: None,
            http_snapshot_fallback: false,
            known_project_identities: None,
            request_completion_marker: false,
        };
        let mut field = |key: &str, value: Value, reads: bool| {
            valid &= reads;
            payload.insert(key.to_owned(), value);
        };
        match draw.below(6) {
            0 => field("afterSequence", json!(-1), false),
            1 => field("afterSequence", json!(MAX_SAFE + 1), false),
            2 | 3 => {
                let after = *draw.pick(&[0, 7, MAX_SAFE]);
                expected.after_sequence = Some(after);
                field("afterSequence", json!(after), true);
            }
            _ => {}
        }
        match draw.below(6) {
            // The schema takes only the literal `true`.
            0 => field("httpSnapshotFallback", json!(false), false),
            1 | 2 => {
                expected.http_snapshot_fallback = true;
                field("httpSnapshotFallback", json!(true), true);
            }
            _ => {}
        }
        match draw.below(6) {
            0 => field("knownProjectIdentities", Value::Null, false),
            1 | 2 => {
                expected.known_project_identities = Some("digest".to_owned());
                field("knownProjectIdentities", json!("digest"), true);
            }
            _ => {}
        }
        match draw.below(6) {
            0 => field("requestCompletionMarker", json!(1), false),
            marker @ (1 | 2) => {
                expected.request_completion_marker = marker == 1;
                field("requestCompletionMarker", json!(marker == 1), true);
            }
            _ => {}
        }
        for trim in ["omitIdleSubagents", "omitOlderSettled"] {
            match draw.below(8) {
                0 => field(trim, json!(true), false),
                1 => field(trim, json!(false), true),
                _ => {}
            }
        }
        let payload = Value::Object(payload);
        assert_eq!(
            Input::read(&payload),
            valid.then_some(expected),
            "{payload}"
        );
    }
}

#[test]
fn invariant_a_resume_is_replayed_only_within_its_gap_the_log_and_its_budget() {
    const GAP: i64 = 1_000;
    const BUDGET: i64 = 8 * 1024 * 1024;
    let mut draw = Draw::new(0x57_02);
    for _ in 0..CASES {
        let high = 5_000;
        let gap = *draw.pick(&[-1, 0, 1, 40, GAP - 1, GAP, GAP + 1]);
        let after = high - gap;
        let pruned = after + *draw.pick(&[-1, 0, 1]);
        let bytes = *draw.pick(&[0, BUDGET - 1, BUDGET, BUDGET + 1]);
        let (read_pruned, read_bytes) = (Flag::new(false), Flag::new(false));
        let resumes = can_resume(
            after,
            high,
            || {
                read_pruned.set(true);
                Ok::<_, ()>(pruned)
            },
            || {
                read_bytes.set(true);
                Ok(bytes)
            },
        );
        let near = (1..=GAP).contains(&gap);
        let logged = after >= pruned;
        assert_eq!(
            resumes,
            Ok(gap == 0 || (near && logged && bytes <= BUDGET)),
            "{gap} {pruned} {bytes}"
        );
        // Neither is read once the answer is known without it.
        assert_eq!(read_pruned.get(), near, "{gap}");
        assert_eq!(read_bytes.get(), near && logged, "{gap} {pruned}");
    }
    assert_eq!(can_resume(1, 2, || Err("pruned"), || Ok(0)), Err("pruned"));
    assert_eq!(can_resume(1, 2, || Ok(0), || Err("bytes")), Err("bytes"));
}

#[test]
fn invariant_every_project_is_sent_with_its_own_identity_or_none_is() {
    let mut draw = Draw::new(0x57_03);
    for _ in 0..CASES {
        let projects = projects(&mut draw);
        let known: Vec<Available> = projects.iter().map(|_| available(&mut draw, 8)).collect();
        let result = known_shells(&projects, known.clone());
        if known.contains(&Available::Unsure) {
            assert!(matches!(result, Err(Stop::Enrichment)), "{known:?}");
            continue;
        }
        let (shells, resolved) = result.unwrap();
        assert_eq!(shells.len(), projects.len());
        let mut roots = Vec::new();
        for ((project, known), sent) in projects.iter().zip(&known).zip(&shells) {
            let Available::Known {
                identity,
                resolved: found,
            } = known
            else {
                unreachable!()
            };
            assert_eq!(sent.workspace_root, project.workspace_root);
            assert_eq!(sent.shell, project.shell(identity));
            if *found {
                roots.push(project.workspace_root.clone());
            }
        }
        assert_eq!(resolved, roots, "{known:?}");
    }
}

#[test]
fn invariant_a_refresh_sends_the_changed_roots_projects_with_their_latest_identities() {
    let mut draw = Draw::new(0x57_04);
    for sequence in 0..CASES as i64 {
        let projects = projects(&mut draw);
        let changes: Vec<Change> = (0..1 + draw.below(5))
            .map(|_| Change {
                workspace_root: format!("/w/{}", draw.below(5)),
                identity: available(&mut draw, 12),
            })
            .collect();
        let identities = match found_identities(&changes) {
            Ok(identities) => identities,
            Err(why) => {
                assert!(matches!(why, Stop::Enrichment));
                assert!(
                    changes
                        .iter()
                        .any(|change| change.identity == Available::Unsure)
                );
                continue;
            }
        };
        assert!(
            changes
                .iter()
                .all(|change| change.identity != Available::Unsure)
        );
        let latest = |root: &str| {
            changes
                .iter()
                .rev()
                .find(|change| change.workspace_root == root)
                .map(|change| match &change.identity {
                    Available::Known { identity, .. } => identity.clone(),
                    Available::Unsure => unreachable!(),
                })
        };
        let item = refreshed(sequence, &projects, &changes, &identities);
        assert_eq!(item["snapshot"]["snapshotSequence"], json!(sequence));
        let expected: Vec<Value> = projects
            .iter()
            .filter_map(|project| Some(project.shell(&latest(&project.workspace_root)?)))
            .collect();
        assert_eq!(item["snapshot"]["projects"], json!(expected), "{changes:?}");
        // Every changed root is marked, once, even one no project has any more.
        let mut roots: Vec<&str> = Vec::new();
        for change in &changes {
            if !roots.contains(&change.workspace_root.as_str()) {
                roots.push(&change.workspace_root);
            }
        }
        assert_eq!(item["resolvedRepositoryIdentityRoots"], json!(roots));
    }
}
