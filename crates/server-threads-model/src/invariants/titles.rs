//! Invariants for `threads::titles`: a title generation reads the store in one order and only as
//! far as it reached, generates only for the thread's current request, carries of a fork only
//! the finished messages its ancestors handed it, oldest ancestor first, and a completion ends
//! the request, renames only with a title that is not blank and applies only a changed title.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::schema::js_trim;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::Refusal;
use crate::threads::titles::{
    Messages, Outcome, Prepared, Project, Reads, Run, complete, inherited_ordinals, is_current,
    messages_for, prepare,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t0","projectId":"p1","title":"Thread","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":"pt1","lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t0"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const SUBJECT: &str = "t0";
const REQUEST: &str = "request-1";
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const THREADS: &[&str] = &["t0", "t1", "t2", "t3"];
const STATUSES: &[&str] = &["completed", "completed", "failed", "rolled_back", "running"];

fn thread(id: &str) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    thread.set("id", json!(id));
    thread.set("title", json!(format!("Title of {id}")));
    thread
}

/// What a generation read, in order.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Thread(String),
    Project(String),
    Messages(String, Option<String>),
    Runs(String),
}

#[derive(Default)]
struct Store {
    threads: HashMap<String, Thread>,
    project: Option<Project>,
    messages: HashMap<String, Vec<Value>>,
    runs: HashMap<String, Vec<Run>>,
    asked: Vec<Asked>,
}

impl Reads for Store {
    type Error = Infallible;

    fn thread(&mut self, thread_id: &str) -> Result<Option<Thread>, Infallible> {
        self.asked.push(Asked::Thread(thread_id.to_owned()));
        Ok(self.threads.get(thread_id).cloned())
    }

    fn project(&mut self, project_id: &str) -> Result<Option<Project>, Infallible> {
        self.asked.push(Asked::Project(project_id.to_owned()));
        Ok(self.project.clone())
    }

    fn messages(&mut self, thread_id: &str, which: Messages<'_>) -> Result<Vec<Value>, Infallible> {
        let initial = match which {
            Messages::Initial(message_id) => Some(message_id.to_owned()),
            Messages::Conversation => None,
        };
        self.asked
            .push(Asked::Messages(thread_id.to_owned(), initial.clone()));
        let all = self.messages.get(thread_id).cloned().unwrap_or_default();
        Ok(match initial {
            Some(id) => all
                .into_iter()
                .filter(|message| message["id"] == id)
                .collect(),
            None => all,
        })
    }

    fn runs(&mut self, thread_id: &str) -> Result<Vec<Run>, Infallible> {
        self.asked.push(Asked::Runs(thread_id.to_owned()));
        Ok(self.runs.get(thread_id).cloned().unwrap_or_default())
    }
}

/// The subject thread and up to three ancestors, each maybe forked from the next (or from one
/// already in the chain), with runs in every status and messages of those runs, of runs that
/// are gone, and of no run.
fn store(draw: &mut Draw) -> Store {
    let mut store = Store::default();
    for (index, id) in THREADS.iter().enumerate() {
        if index > 0 && draw.below(8) == 0 {
            continue;
        }
        let mut thread = thread(id);
        let created = NOW - 10_000 * (index as i64 + 1);
        thread.set("createdAt", json!(iso(created)));
        if draw.below(5) == 0 {
            thread.set("historyOrigin", json!("v1_import"));
        }
        if draw.below(8) == 0 {
            thread.set(
                "lineage",
                json!({ "parentThreadId": "p", "relationshipToParent": "fork", "rootThreadId": "p", "sideChat": true }),
            );
        }
        let parent = match draw.below(8) {
            0 => THREADS[draw.below(THREADS.len())],
            _ => THREADS.get(index + 1).copied().unwrap_or("t9"),
        };
        let run = format!("{parent}-r{}", draw.below(4));
        let forked = match draw.below(8) {
            0 => Value::Null,
            1 => json!({ "type": "latest", "threadId": parent }),
            2 => json!({ "type": "run", "threadId": parent }),
            _ => json!({ "type": "run", "threadId": parent, "runId": run }),
        };
        thread.set("forkedFrom", forked);
        let mut regeneration = json!({ "requestId": REQUEST });
        if draw.below(6) == 0 {
            regeneration = json!({ "requestId": "request-0" });
        }
        if draw.below(8) == 0 {
            regeneration = Value::Null;
        }
        thread.set("titleRegeneration", regeneration);
        if draw.below(10) == 0 {
            thread.set("deletedAt", json!(iso(NOW - 1)));
        }
        let runs: Vec<Run> = (0..draw.below(4))
            .map(|ordinal| Run {
                id: format!("{id}-r{ordinal}"),
                ordinal: ordinal as i64 + 1,
                status: (*draw.pick(STATUSES)).to_owned(),
                completed_at: (draw.below(3) != 0)
                    .then(|| iso(NOW - 30_000 + draw.below(30_000) as i64)),
            })
            .collect();
        let messages: Vec<Value> = (0..draw.below(6))
            .map(|index| {
                let run = match draw.below(4) {
                    0 => Value::Null,
                    _ => json!(format!("{id}-r{}", draw.below(5))),
                };
                json!({
                    "id": format!("{id}-m{index}"),
                    "role": *draw.pick(&["user", "assistant"]),
                    "runId": run,
                    "streaming": draw.below(5) == 0,
                })
            })
            .collect();
        store.threads.insert((*id).to_owned(), thread);
        store.runs.insert((*id).to_owned(), runs);
        store.messages.insert((*id).to_owned(), messages);
    }
    if draw.below(8) != 0 {
        store.project = Some(Project {
            title: "Project".to_owned(),
            workspace_root: "/work".to_owned(),
        });
    }
    store
}

fn kind(draw: &mut Draw) -> Value {
    match draw.below(4) {
        0 => json!({ "type": "initial", "messageId": "t0-m0" }),
        1 => json!({ "type": "initial" }),
        _ => json!({ "type": "regenerate" }),
    }
}

fn prepared(store: &mut Store, kind: &Value) -> Prepared {
    match prepare(store, SUBJECT, REQUEST, kind) {
        Ok(prepared) => prepared,
        Err(never) => match never {},
    }
}

/// The thread and run a thread names as its fork source, if it is a fork that is not a side
/// chat.
fn forked_from(thread: &Thread) -> Option<(String, String)> {
    let forked = thread.get("forkedFrom")?;
    let side_chat = thread
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true);
    (forked["type"] == "run" && !side_chat).then_some(())?;
    Some((
        forked["threadId"].as_str()?.to_owned(),
        forked["runId"].as_str()?.to_owned(),
    ))
}

#[test]
fn invariant_a_title_generation_reads_in_one_order_and_only_as_far_as_it_reached() {
    let mut draw = Draw::new(0x7171_0001);
    for _ in 0..CASES {
        let mut store = store(&mut draw);
        let kind = kind(&mut draw);
        let prepared = prepared(&mut store, &kind);
        let asked = store.asked.clone();
        assert_eq!(asked.first(), Some(&Asked::Thread(SUBJECT.to_owned())));
        let Some(subject) = store
            .threads
            .get(SUBJECT)
            .filter(|thread| is_current(thread, REQUEST))
        else {
            assert_eq!(asked.len(), 1, "{asked:?}");
            continue;
        };
        assert_eq!(asked.get(1), Some(&Asked::Project("p1".to_owned())));
        if store.project.is_none() {
            assert_eq!(asked.len(), 2, "{asked:?}");
            continue;
        }
        let initial = match messages_for(&kind) {
            Messages::Initial(id) => Some(id.to_owned()),
            Messages::Conversation => None,
        };
        assert_eq!(
            initial.is_some(),
            kind["type"] == "initial" && kind["messageId"].is_string()
        );
        assert_eq!(
            asked.get(2),
            Some(&Asked::Messages(SUBJECT.to_owned(), initial))
        );
        // Each ancestor in turn: the thread, its runs, then its conversation, each read once,
        // and none after one that is gone or no longer has the run it was forked at.
        let mut current = subject.clone();
        let mut seen = HashSet::from([SUBJECT.to_owned()]);
        let mut rest = &asked[3..];
        while let Some((parent, run_id)) = forked_from(&current) {
            if !seen.insert(parent.clone()) {
                break;
            }
            assert_eq!(
                rest.first(),
                Some(&Asked::Thread(parent.clone())),
                "{asked:?}"
            );
            let Some(source) = store.threads.get(&parent) else {
                rest = &rest[1..];
                break;
            };
            assert_eq!(rest.get(1), Some(&Asked::Runs(parent.clone())), "{asked:?}");
            // A run rewound before the fork counts as gone.
            let inherited = inherited_ordinals(
                store.runs[&parent].clone(),
                current.millis("createdAt").unwrap_or(i64::MAX),
            );
            if !inherited.contains_key(&run_id) {
                rest = &rest[2..];
                break;
            }
            assert_eq!(
                rest.get(2),
                Some(&Asked::Messages(parent.clone(), None)),
                "{asked:?}"
            );
            rest = &rest[3..];
            current = source.clone();
        }
        assert!(rest.is_empty(), "{asked:?}");
        assert!(matches!(prepared, Prepared::Generate(_)));
    }
}

#[test]
fn invariant_only_the_current_request_of_a_live_thread_generates() {
    let mut draw = Draw::new(0x7171_0002);
    for _ in 0..CASES {
        let mut store = store(&mut draw);
        let kind = kind(&mut draw);
        let prepared = prepared(&mut store, &kind);
        let subject = store.threads.get(SUBJECT);
        let current = subject.is_some_and(|thread| {
            !thread.has("deletedAt")
                && thread.get("titleRegeneration").unwrap()["requestId"] == REQUEST
        });
        match &prepared {
            Prepared::Stale => assert!(!current),
            Prepared::Done(outcome) => {
                assert!(current && store.project.is_none());
                assert_eq!(
                    outcome,
                    &Outcome::Failed("This thread's project no longer exists.".to_owned())
                );
            }
            Prepared::Generate(input) => {
                assert!(current && store.project.is_some());
                let subject = subject.unwrap();
                assert_eq!(input["kind"], kind);
                assert_eq!(input["projectId"], "p1");
                assert_eq!(input["projectTitle"], "Project");
                assert_eq!(input["workspaceRoot"], "/work");
                assert_eq!(input["threadTitle"], subject.get("title").unwrap().clone());
                assert_eq!(input["worktreePath"], Value::Null);
                // An initial title reads only the message that launched the thread.
                let messages = input["messages"].as_array().unwrap();
                if kind["messageId"].is_string() && kind["type"] == "initial" {
                    assert!(messages.iter().all(|message| message["id"] == "t0-m0"));
                } else {
                    assert_eq!(messages, &store.messages[SUBJECT]);
                }
            }
        }
    }
}

#[test]
fn invariant_a_fork_title_carries_only_finished_inherited_messages_oldest_ancestor_first() {
    let mut draw = Draw::new(0x7171_0003);
    let mut carried = 0;
    for _ in 0..CASES {
        let mut store = store(&mut draw);
        let kind = kind(&mut draw);
        let Prepared::Generate(input) = prepared(&mut store, &kind) else {
            continue;
        };
        let subject = &store.threads[SUBJECT];
        let Some(source) = input.get("forkSource") else {
            // No fork source: not a fork, a side chat, or a source that is gone or no longer
            // has the run it was forked at.
            let first = forked_from(subject);
            assert!(
                first.is_none_or(|(parent, run_id)| {
                    parent == SUBJECT
                        || !store.threads.contains_key(&parent)
                        || !inherited_ordinals(
                            store.runs[&parent].clone(),
                            subject.millis("createdAt").unwrap(),
                        )
                        .contains_key(&run_id)
                        || store.asked.iter().any(|asked| {
                            matches!(asked, Asked::Thread(id) if !store.threads.contains_key(id))
                        })
                }),
                "{:?}",
                store.asked
            );
            continue;
        };
        carried += 1;
        let (parent, _) = forked_from(subject).unwrap();
        assert_eq!(
            source["title"],
            store.threads[&parent].get("title").unwrap().clone()
        );
        // The ancestors the walk read the conversation of, nearest first.
        let walked: Vec<String> = store
            .asked
            .iter()
            .skip(3)
            .filter_map(|asked| match asked {
                Asked::Messages(id, None) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert!(!walked.is_empty() && !walked.contains(&SUBJECT.to_owned()));
        let depth: HashMap<&str, usize> = walked
            .iter()
            .enumerate()
            .map(|(depth, id)| (id.as_str(), depth))
            .collect();
        let messages = source["messages"].as_array().unwrap();
        let owner = |message: &Value| -> String {
            let id = message["id"].as_str().unwrap();
            id[..id.find('-').unwrap()].to_owned()
        };
        // Oldest ancestor first, each ancestor's messages in the order it stored them.
        let depths: Vec<usize> = messages
            .iter()
            .map(|message| depth[owner(message).as_str()])
            .collect();
        assert!(
            depths.windows(2).all(|pair| pair[0] >= pair[1]),
            "{depths:?}"
        );
        for (index, ancestor) in walked.iter().enumerate() {
            let child = if index == 0 {
                subject
            } else {
                &store.threads[&walked[index - 1]]
            };
            let (_, run_id) = forked_from(child).unwrap();
            let ordinals = inherited_ordinals(
                store.runs[ancestor].clone(),
                child.millis("createdAt").unwrap_or(i64::MAX),
            );
            let through = ordinals[&run_id];
            let imported = store.threads[ancestor].text("historyOrigin") == Some("v1_import");
            let expected: Vec<&Value> = store.messages[ancestor]
                .iter()
                .filter(|message| {
                    message["streaming"] != true
                        && match message["runId"].as_str() {
                            None => imported,
                            Some(run) => ordinals.get(run).is_some_and(|at| *at <= through),
                        }
                })
                .collect();
            let kept: Vec<&Value> = messages
                .iter()
                .filter(|message| &owner(message) == ancestor)
                .collect();
            assert_eq!(kept, expected, "{ancestor}");
        }
    }
    assert!(carried > CASES / 20, "{carried}");
}

#[test]
fn invariant_a_fork_inherits_every_run_but_those_rewound_before_it() {
    let mut draw = Draw::new(0x7171_0004);
    for _ in 0..CASES {
        let store = store(&mut draw);
        let forked_at = NOW - draw.below(40_000) as i64;
        for runs in store.runs.values() {
            let ordinals = inherited_ordinals(runs.clone(), forked_at);
            for run in runs {
                let rewound_before = run.status == "rolled_back"
                    && run
                        .completed_at
                        .as_deref()
                        .and_then(tern_server_wire::time::parse_millis)
                        .is_some_and(|at| at < forked_at);
                assert_eq!(
                    ordinals.get(&run.id),
                    (!rewound_before).then_some(&run.ordinal)
                );
            }
            assert!(
                ordinals
                    .keys()
                    .all(|id| runs.iter().any(|run| &run.id == id))
            );
        }
    }
}

#[test]
fn invariant_completing_ends_the_request_and_applies_only_a_changed_title() {
    const TITLES: &[&str] = &[
        "Title of t0",
        "New title",
        "  New title  ",
        "",
        " \n\t",
        "Other",
    ];
    let mut draw = Draw::new(0x7171_0005);
    for _ in 0..CASES {
        let mut subject = thread(SUBJECT);
        subject.set("titleRegeneration", json!({ "requestId": REQUEST }));
        if draw.below(3) == 0 {
            subject.set(
                "lastTitleRegeneration",
                json!({ "status": "failed", "requestId": "request-0" }),
            );
        }
        let outcome = match draw.below(3) {
            0 => Outcome::Renamed((*draw.pick(TITLES)).to_owned()),
            1 => Outcome::Unchanged,
            _ => Outcome::Failed("No model".to_owned()),
        };
        let regenerate = draw.below(2) == 0;
        let now = iso(NOW);
        let decided = complete(
            SUBJECT,
            subject.clone(),
            REQUEST,
            regenerate,
            &outcome,
            &now,
        );
        if let Outcome::Renamed(title) = &outcome
            && js_trim(title).is_empty()
        {
            assert!(
                matches!(&decided, Err(Refusal::Dispatch(message)) if message == "The generated title is empty."),
                "{decided:?}"
            );
            continue;
        }
        let plan = decided.unwrap();
        assert_eq!(plan.events.len(), 1);
        let event = &plan.events[0];
        assert_eq!(event.kind, "thread.metadata-updated");
        assert_eq!(event.thread_id, SUBJECT);
        assert_eq!(event.occurred_at, now);
        assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
        assert_eq!(event.thread.as_ref(), Some(&event.payload));
        let payload = &event.payload;
        assert_eq!(payload["titleRegeneration"], Value::Null);
        assert_eq!(payload["updatedAt"], now);
        let title = match &outcome {
            Outcome::Renamed(title) => {
                assert_eq!(payload["titleRenamed"], false);
                js_trim(title).to_owned()
            }
            _ => {
                assert!(
                    payload
                        .get("titleRenamed")
                        .is_none_or(|renamed| renamed != false)
                );
                "Title of t0".to_owned()
            }
        };
        assert_eq!(payload["title"], title);
        // Only a regeneration records how it ended; an initial title leaves the last one.
        let last = payload.get("lastTitleRegeneration");
        if let Some(last) = last.filter(|_| regenerate) {
            let status = match &outcome {
                Outcome::Renamed(_) => "renamed",
                Outcome::Unchanged => "unchanged",
                Outcome::Failed(_) => "failed",
            };
            assert_eq!(last["status"], status);
            assert_eq!(last["requestId"], REQUEST);
            assert_eq!(last["completedAt"], now);
            let message = match &outcome {
                Outcome::Failed(message) => Some(json!(message)),
                _ => None,
            };
            assert_eq!(last.get("message"), message.as_ref());
        } else {
            assert!(!regenerate);
            assert_eq!(last, subject.get("lastTitleRegeneration"));
        }
        let applied: Vec<&Value> = plan.effects.iter().map(|effect| &effect.request).collect();
        if title == "Title of t0" {
            assert!(applied.is_empty(), "{applied:?}");
        } else {
            assert_eq!(
                applied,
                [&json!({ "type": "provider-session.apply-thread-title", "title": title })]
            );
            assert_eq!(
                plan.effects[0].id,
                format!("effect:{REQUEST}:title-complete:provider-session.apply-thread-title")
            );
        }
    }
}
