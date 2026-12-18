//! Which turn items a timeline shows (`createOrchestrationV2TurnItemVisibility` in
//! `packages/shared/src/orchestrationV2Timeline.ts`): none of a rolled-back run, not the queued
//! turn of a run still held, and not a replaced attempt's stop result without its request.

use std::collections::{HashMap, HashSet};

/// What visibility reads of a run.
pub struct Run<'a> {
    pub id: &'a str,
    pub status: &'a str,
    /// Whether `startedAt` is set.
    pub started: bool,
}

/// What visibility reads of an attempt.
pub struct Attempt<'a> {
    pub run_id: &'a str,
    pub root_node_id: &'a str,
    pub status: &'a str,
}

/// What visibility reads of an item.
#[derive(Clone, Copy)]
pub struct Item<'a> {
    pub kind: &'a str,
    pub run_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub input_intent: Option<&'a str>,
}

/// `isHeldRun`: a run that started received its queued input.
fn is_held(run: &Run<'_>) -> bool {
    run.status == "queued" || (run.status == "cancelled" && !run.started)
}

pub struct Visibility {
    statuses: HashMap<String, String>,
    superseded_roots: HashMap<String, HashSet<String>>,
    interrupt_runs: HashSet<Option<String>>,
}

impl Visibility {
    pub fn new<'a>(
        runs: impl IntoIterator<Item = Run<'a>>,
        attempts: impl IntoIterator<Item = Attempt<'a>>,
        items: impl IntoIterator<Item = Item<'a>>,
    ) -> Self {
        let mut statuses = HashMap::new();
        for run in runs {
            if run.status == "rolled_back" || is_held(&run) {
                statuses.insert(run.id.to_owned(), run.status.to_owned());
            } else {
                statuses.remove(run.id);
            }
        }
        let mut superseded_roots: HashMap<String, HashSet<String>> = HashMap::new();
        for attempt in attempts {
            if attempt.status == "superseded" {
                superseded_roots
                    .entry(attempt.run_id.to_owned())
                    .or_default()
                    .insert(attempt.root_node_id.to_owned());
            }
        }
        let mut interrupt_runs = HashSet::new();
        if !superseded_roots.is_empty() {
            for item in items {
                if item.kind == "run_interrupt_request" {
                    interrupt_runs.insert(item.run_id.map(str::to_owned));
                }
            }
        }
        Self {
            statuses,
            superseded_roots,
            interrupt_runs,
        }
    }

    pub fn is_visible(&self, item: Item<'_>) -> bool {
        if self.statuses.is_empty() && self.superseded_roots.is_empty() {
            return true;
        }
        let status = item
            .run_id
            .and_then(|run| self.statuses.get(run))
            .map(String::as_str);
        if status == Some("rolled_back") {
            return false;
        }
        if matches!(status, Some("queued" | "cancelled"))
            && item.kind == "user_message"
            && item.input_intent == Some("queued_turn")
        {
            return false;
        }
        !(item.kind == "run_interrupt_result"
            && match (item.run_id, item.node_id) {
                (Some(run), Some(node)) => {
                    self.superseded_roots
                        .get(run)
                        .is_some_and(|roots| roots.contains(node))
                        && !self.interrupt_runs.contains(&Some(run.to_owned()))
                }
                _ => false,
            })
    }
}
