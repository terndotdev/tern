//! What `orchestration.subscribeShell` (`subscribeOrchestrationV2Shell` in `ws.ts`) decides: the
//! payload it reads (`Input`), whether a resume can be replayed (`can_resume`), the project
//! shells it sends for what enrichment knows (`known_shells`, `refreshed`) and why it stops
//! (`Stop`). `tern-server-projection`'s `shell::stream` reads the events and rows and runs it.

use std::collections::HashMap;

use serde_json::Value;

use super::items::{self, ProjectShell};
use super::project::Project;
use super::thread::Unported;
use crate::enrich::{Available, Change};

/// `SHELL_RESUME_MAX_GAP`.
const RESUME_MAX_GAP: i64 = 1_000;
/// `SHELL_REPLAY_PAYLOAD_BUDGET_BYTES`.
const REPLAY_PAYLOAD_BUDGET: i64 = 8 * 1024 * 1024;

/// `OrchestrationV2SubscribeShellInput`, as far as Rust answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub after_sequence: Option<i64>,
    pub http_snapshot_fallback: bool,
    pub known_project_identities: Option<String>,
    pub request_completion_marker: bool,
}

impl Input {
    /// `None` for a payload upstream refuses, and for the trims Rust does not port
    /// (`omitIdleSubagents`, `omitOlderSettled`).
    pub fn read(payload: &Value) -> Option<Self> {
        let object = payload.as_object()?;
        let after_sequence = match object.get("afterSequence") {
            None => None,
            // `NonNegativeInt`: a safe integer, zero or more.
            Some(value) => Some(
                value
                    .as_i64()
                    .filter(|n| (0..=9_007_199_254_740_991).contains(n))?,
            ),
        };
        let http_snapshot_fallback = match object.get("httpSnapshotFallback") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => return None,
        };
        let known_project_identities = match object.get("knownProjectIdentities") {
            None => None,
            Some(Value::String(known)) => Some(known.clone()),
            Some(_) => return None,
        };
        let request_completion_marker = match object.get("requestCompletionMarker") {
            None => false,
            Some(Value::Bool(marker)) => *marker,
            Some(_) => return None,
        };
        for trim in ["omitIdleSubagents", "omitOlderSettled"] {
            match object.get(trim) {
                None | Some(Value::Bool(false)) => {}
                Some(_) => return None,
            }
        }
        Some(Self {
            after_sequence,
            http_snapshot_fallback,
            known_project_identities,
            request_completion_marker,
        })
    }
}

/// Why the stream stops before the client ends it.
#[derive(Debug)]
pub enum Stop {
    /// A payload Rust does not read: one upstream refuses, or a trim Rust does not port.
    Input,
    /// A row needs a feature Rust does not port.
    Row(Unported),
    /// An identity upstream's source control providers could refine.
    Enrichment,
    /// A read failed.
    Store,
    /// The client fell further behind than upstream's live budget allows.
    Overflow,
}

impl From<Unported> for Stop {
    fn from(why: Unported) -> Self {
        Self::Row(why)
    }
}

/// `canResumeShellFrom`: whether a client that holds the shell at `after` gets the events since,
/// up to `high`, rather than a snapshot. The event log's pruning and the bytes to replay are read
/// only while the answer still depends on them.
pub fn can_resume<E>(
    after: i64,
    high: i64,
    pruned_through: impl FnOnce() -> Result<i64, E>,
    replay_payload_bytes: impl FnOnce() -> Result<i64, E>,
) -> Result<bool, E> {
    if after == high {
        return Ok(true);
    }
    let gap = high - after;
    if !(0..=RESUME_MAX_GAP).contains(&gap) {
        return Ok(false);
    }
    if after < pruned_through()? {
        return Ok(false);
    }
    Ok(replay_payload_bytes()? <= REPLAY_PAYLOAD_BUDGET)
}

/// `enrichProjectShells`: each project with its identity, and the roots a lookup resolved, from
/// what enrichment has for each project, or a stop for an identity it is unsure of.
pub fn known_shells(
    projects: &[Project],
    available: Vec<Available>,
) -> Result<(Vec<ProjectShell>, Vec<String>), Stop> {
    let mut shells = Vec::with_capacity(projects.len());
    let mut resolved = Vec::new();
    for (project, available) in projects.iter().zip(available) {
        let Available::Known {
            identity,
            resolved: found,
        } = available
        else {
            return Err(Stop::Enrichment);
        };
        if found {
            resolved.push(project.workspace_root.clone());
        }
        shells.push(ProjectShell {
            workspace_root: project.workspace_root.clone(),
            shell: project.shell(&identity),
        });
    }
    Ok((shells, resolved))
}

/// The identities a group of finished lookups found, the latest of each root, or a stop for one
/// enrichment is unsure of.
pub fn found_identities(changes: &[Change]) -> Result<HashMap<&str, &Value>, Stop> {
    changes
        .iter()
        .map(|change| match &change.identity {
            Available::Known { identity, .. } => Ok((change.workspace_root.as_str(), identity)),
            Available::Unsure => Err(Stop::Enrichment),
        })
        .collect()
}

/// The refresh for a group of finished lookups: the projects of the changed roots with their new
/// identities, marked with every changed root.
pub fn refreshed(
    sequence: i64,
    projects: &[Project],
    changes: &[Change],
    identities: &HashMap<&str, &Value>,
) -> Value {
    let changed: Vec<ProjectShell> = projects
        .iter()
        .filter_map(|project| {
            identities
                .get(project.workspace_root.as_str())
                .map(|identity| ProjectShell {
                    workspace_root: project.workspace_root.clone(),
                    shell: project.shell(identity),
                })
        })
        .collect();
    let roots: Vec<String> = changes
        .iter()
        .map(|change| change.workspace_root.clone())
        .collect();
    items::refresh(sequence, &changed, &roots)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rust_reads_the_inputs_it_ports_and_refuses_the_rest() {
        let read = |payload: Value| Input::read(&payload);
        assert_eq!(
            read(json!({ "requestCompletionMarker": true })),
            Some(Input {
                after_sequence: None,
                http_snapshot_fallback: false,
                known_project_identities: None,
                request_completion_marker: true,
            })
        );
        assert_eq!(
            read(json!({
                "afterSequence": 4,
                "httpSnapshotFallback": true,
                "knownProjectIdentities": "x",
                "omitIdleSubagents": false,
            })),
            Some(Input {
                after_sequence: Some(4),
                http_snapshot_fallback: true,
                known_project_identities: Some("x".to_owned()),
                request_completion_marker: false,
            })
        );
        for refused in [
            json!(null),
            json!([]),
            json!({ "afterSequence": -1 }),
            json!({ "afterSequence": 1.5 }),
            json!({ "httpSnapshotFallback": false }),
            json!({ "requestCompletionMarker": "yes" }),
            json!({ "knownProjectIdentities": 1 }),
            json!({ "omitIdleSubagents": true }),
            json!({ "omitOlderSettled": true }),
        ] {
            assert_eq!(read(refused.clone()), None, "{refused}");
        }
    }
}
