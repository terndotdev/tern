//! What a provider switch decides, ported from `providerSwitchHandoff` and
//! `ensureContextHandoff` in `Orchestrator.ts`, from the runs and provider threads
//! `tern-server-threads`' `switch` reads and hands in: whether a message switches provider
//! instance, the root provider thread the run goes to, the runs the handoff covers and how
//! (`full_thread_summary` for a target with no native conversation, else
//! `delta_since_target_last_seen`), whether the target instance can take that handoff, the source
//! point a run is cited by, and whether the message switches between isolated accounts of one
//! provider, which starts a new conversation instead (`account_switch`) and refuses a handoff
//! prepared before it (`handoff_refusal`).
//!
//! What reads the store or asks a provider stays there: the runs, provider threads and provider
//! turns, the boundary, the target's capabilities and the handoff the bridge prepares.

use serde_json::{Map, Value, json};
use tern_server_wire::time::parse_millis;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A record's `ordinal`, 0 for none.
pub fn ordinal_of(record: &Record) -> i64 {
    record
        .get("ordinal")
        .and_then(Value::as_i64)
        .unwrap_or_default()
}

/// `isHandoffSourceRun`: a run that reached its provider.
pub fn is_handoff_source(run: &Record) -> bool {
    match text(run, "status") {
        Some("completed" | "failed" | "interrupted") => true,
        // A queued request cancelled before it started never reached any provider.
        Some("cancelled") => !run.get("startedAt").is_none_or(Value::is_null),
        _ => false,
    }
}

/// Whether a message switches provider instance: the provider thread its conversation continues
/// on belongs to another instance than the one selected. A thread with none switches nothing.
pub fn switches(selected: &str, active: Option<&str>) -> bool {
    active.is_some_and(|active| active != selected)
}

/// What a switch reads of the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    /// The provider thread the run goes to (`rootProviderThreadsForProvider(…)[0]`); `None` for
    /// a new one.
    pub target: Option<Record>,
    /// The runs the handoff covers, oldest first.
    pub covered: Vec<Record>,
    /// The latest run that reached a provider.
    pub latest: Option<Record>,
    /// The latest run the target thread took (`lastDeliveredRunForProviderThread`).
    pub target_last: Option<Record>,
    pub runs: Vec<Record>,
}

impl Switch {
    /// Whether the target has no native conversation to add a delta to.
    pub fn needs_full_context(&self) -> bool {
        self.target
            .as_ref()
            .is_none_or(|target| target.get("nativeThreadRef").is_none_or(Value::is_null))
    }

    pub fn strategy(&self) -> &'static str {
        if self.needs_full_context() {
            "full_thread_summary"
        } else {
            "delta_since_target_last_seen"
        }
    }

    pub fn covered_ids(&self) -> Vec<String> {
        self.covered
            .iter()
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect()
    }

    /// The provider threads the covered runs ran on, each once.
    pub fn from_provider_thread_ids(&self) -> Vec<Value> {
        let mut ids: Vec<Value> = Vec::new();
        for run in &self.covered {
            if let Some(id) = run.get("providerThreadId").filter(|id| !id.is_null())
                && !ids.contains(id)
            {
                ids.push(id.clone());
            }
        }
        ids
    }

    /// The ordinal of the run the message makes: one past the thread's last.
    pub fn next_ordinal(&self) -> i64 {
        self.runs.iter().map(ordinal_of).max().unwrap_or(0) + 1
    }

    /// The ordinals of the first and last covered runs, 0 for none.
    pub fn covered_span(&self) -> (i64, i64) {
        (
            self.covered.first().map_or(0, ordinal_of),
            self.covered.last().map_or(0, ordinal_of),
        )
    }
}

/// The root provider thread a switch hands the conversation to, from the instance's root provider
/// threads of the thread: one of the thread's own that started after the boundary, with the
/// latest run, then the latest update; the earliest read on a tie. `None` for a new one.
pub fn target(mut roots: Vec<Record>, thread_id: &str, boundary: i64) -> Option<Record> {
    roots.retain(|candidate| {
        text(candidate, "appThreadId") == Some(thread_id)
            && !super::boundary::predates(candidate, boundary)
    });
    roots.sort_by(|left, right| {
        let last = |thread: &Record| {
            thread
                .get("lastRunOrdinal")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let updated = |thread: &Record| {
            text(thread, "updatedAt")
                .and_then(parse_millis)
                .unwrap_or(0)
        };
        last(right)
            .cmp(&last(left))
            .then(updated(right).cmp(&updated(left)))
    });
    roots.into_iter().next()
}

/// `lastDeliveredRunForProviderThread`: the latest run that reached the provider on `target` and
/// was delivered to it: a completed one, or one whose active attempt has a provider turn that
/// kept its prompt, as `delivered` answers for the attempt's id. `delivered` is asked newest run
/// first, and only of a run that did not complete.
pub fn target_last<E>(
    runs: &[Record],
    target: &Record,
    mut delivered: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<Record>, E> {
    for run in runs.iter().rev() {
        if !is_handoff_source(run) || run.get("providerThreadId") != target.get("id") {
            continue;
        }
        let reached = text(run, "status") == Some("completed")
            || match text(run, "activeAttemptId") {
                None => false,
                Some(attempt) => delivered(attempt)?,
            };
        if reached {
            return Ok(Some(run.clone()));
        }
    }
    Ok(None)
}

/// The latest run that reached a provider and the runs a switch covers: those that reached one
/// from the boundary on, after the target's last and up to the latest, oldest first.
pub fn covered(
    runs: &[Record],
    boundary: i64,
    target_last: Option<&Record>,
) -> (Option<Record>, Vec<Record>) {
    let latest = runs.iter().rfind(|run| is_handoff_source(run)).cloned();
    let covered = match &latest {
        None => Vec::new(),
        Some(latest) => {
            let after = target_last.map_or(0, ordinal_of);
            runs.iter()
                .filter(|run| {
                    is_handoff_source(run)
                        && ordinal_of(run) >= boundary
                        && ordinal_of(run) > after
                        && ordinal_of(run) <= ordinal_of(latest)
                })
                .cloned()
                .collect()
        }
    };
    (latest, covered)
}

/// What a switch to an instance hands over, from the thread's runs in ordinal order, the
/// instance's root provider threads and the boundary. `delivered` answers for a run's attempt as
/// in [`target_last`], and is asked only when there is a target.
pub fn switch<E>(
    runs: Vec<Record>,
    roots: Vec<Record>,
    thread_id: &str,
    boundary: i64,
    delivered: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Switch, E> {
    let target = target(roots, thread_id, boundary);
    let target_last = match &target {
        Some(target) => target_last(&runs, target, delivered)?,
        None => None,
    };
    let (latest, covered) = covered(&runs, boundary, target_last.as_ref());
    Ok(Switch {
        target,
        covered,
        latest,
        target_last,
        runs,
    })
}

/// `ensureContextHandoff`: why the target instance cannot take the handoff, from its
/// capabilities' `context`, or `None` when it can. `full` is whether the handoff is a full-thread
/// summary rather than a delta.
pub fn unsupported(context: &Value, full: bool) -> Option<&'static str> {
    if context["canConsumeHandoffSummaries"] != true {
        Some("providerInstanceId cannot consume handoff summaries")
    } else if context["acceptsSyntheticUserContext"] != true {
        Some("providerInstanceId cannot receive synthetic user context")
    } else if !full && context["supportsDeltaHandoff"] != true {
        Some("providerInstanceId does not support delta handoff")
    } else if full && context["supportsFullThreadHandoff"] != true {
        Some("providerInstanceId does not support full-thread handoff")
    } else {
        None
    }
}

/// The error a switch to an instance that cannot take its handoff fails with.
pub fn unsupported_error(instance: &str, detail: &str) -> String {
    format!("Provider instance {instance} does not support context_handoff: {detail}")
}

/// `contextSourcePointForRun`: where a run stands, with the native references of the provider
/// thread it ran on and of its provider turn when they were read and have one.
///
/// # Panics
///
/// When `run` has no `id`, as every run the store keeps has.
pub fn source_point(
    thread_id: &str,
    run: &Record,
    provider_thread: Option<&Record>,
    provider_turn: Option<&Record>,
) -> Value {
    let mut point = Map::new();
    point.insert("threadId".into(), json!(thread_id));
    point.insert("runId".into(), run["id"].clone());
    if let Some(checkpoint) = run.get("checkpointId").filter(|id| !id.is_null()) {
        point.insert("checkpointId".into(), checkpoint.clone());
    }
    if let Some(reference) = provider_thread
        .and_then(|thread| thread.get("nativeThreadRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerThreadRef".into(), reference.clone());
    }
    if let Some(reference) = provider_turn
        .and_then(|turn| turn.get("nativeTurnRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerTurnRef".into(), reference.clone());
    }
    Value::Object(point)
}

/// An isolated account switch starts a new conversation even when returning to an
/// instance that already has a native thread. Check the stored conversation,
/// not the most recent selection (which can change twice before a send).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSwitch {
    pub codex: bool,
    pub source: String,
    pub target: String,
}

const UNVERIFIED: &str =
    "Could not verify the Codex account switch. Check the selected provider and try again.";

const ACCOUNT_CHANGED: &str =
    "The selected Google account changed. Check the account and try again.";

impl AccountSwitch {
    /// Why a message is refused once the switch it was prepared for no longer holds.
    pub fn changed(&self) -> &'static str {
        if self.codex {
            UNVERIFIED
        } else {
            ACCOUNT_CHANGED
        }
    }

    /// Why a message that `resumes` a turn cannot make the switch: a turn stays with the account
    /// it ran on.
    pub fn refusal(&self, resumes: bool) -> Option<&'static str> {
        resumes.then_some(if self.codex {
            "A turn cannot resume in a different Codex home. Send a new message."
        } else {
            "A turn cannot resume on a different Google account. Send a new message."
        })
    }
}

/// The switch between isolated accounts a message makes, from the provider thread its
/// conversation continues on (`active`) to the instance `target`, or why it cannot be verified.
/// `None` for any other change of instance. A Google account counts only for a `manual` message:
/// a scheduled one keeps its handoff.
///
/// `shadow` says whether an id is one tern gives an isolated Codex account, and `driver_of` the
/// driver an instance runs on now.
pub fn account_switch(
    active: &Record,
    target: &str,
    target_driver: Option<&str>,
    manual: bool,
    shadow: fn(&str) -> bool,
    driver_of: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<AccountSwitch>, String> {
    match codex_switch(active, target, target_driver, shadow, driver_of)? {
        None if manual => google_switch(active, target, target_driver),
        change => Ok(change),
    }
}

/// Why a message that hands its conversation over from `active` to the instance `target` is
/// refused: the selection became a switch between accounts after the handoff was prepared, so
/// what `account_switch` would start fresh must not be delivered. The arguments are its own.
pub fn handoff_refusal(
    active: &Record,
    target: &str,
    target_driver: &str,
    manual: bool,
    shadow: fn(&str) -> bool,
    driver_of: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    match codex_switch(active, target, Some(target_driver), shadow, driver_of) {
        Ok(None) => {}
        Ok(Some(change)) => return Some(change.changed().to_owned()),
        Err(reason) => return Some(reason),
    }
    let google = manual && !matches!(google_switch(active, target, Some(target_driver)), Ok(None));
    google.then(|| ACCOUNT_CHANGED.to_owned())
}

fn codex_switch(
    active: &Record,
    target: &str,
    target_driver: Option<&str>,
    shadow: fn(&str) -> bool,
    driver_of: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<AccountSwitch>, String> {
    let source = text(active, "providerInstanceId").filter(|s| !s.is_empty());
    if source == Some(target) || !(shadow(target) || source.is_some_and(shadow)) {
        return Ok(None);
    }
    let source = source.ok_or(UNVERIFIED)?;
    let driver = text(active, "driver").ok_or(UNVERIFIED)?;
    let target_driver = target_driver.ok_or(UNVERIFIED)?;
    // Reserved IDs are filtered from ordinary settings by the store. Verify
    // the live rows as well as the driver recorded on the conversation.
    if (shadow(source) && driver != "codex")
        || (shadow(target) && target_driver != "codex")
        || driver_of(source).as_deref() != Some(driver)
    {
        return Err(UNVERIFIED.into());
    }
    Ok(
        (driver == "codex" && target_driver == "codex").then(|| AccountSwitch {
            codex: true,
            source: source.into(),
            target: target.into(),
        }),
    )
}

fn google_switch(
    active: &Record,
    target: &str,
    target_driver: Option<&str>,
) -> Result<Option<AccountSwitch>, String> {
    let source = text(active, "providerInstanceId").filter(|id| !id.is_empty());
    let driver = text(active, "driver").filter(|driver| !driver.is_empty());
    if source == Some(target)
        || (driver != Some("antigravity") && target_driver != Some("antigravity"))
    {
        return Ok(None);
    }
    match (source, driver, target_driver) {
        (Some(source), Some("antigravity"), Some("antigravity")) => {
            Ok(Some(AccountSwitch { codex: false, source: source.to_owned(), target: target.to_owned() }))
        }
        (Some(_), Some(_), Some(_)) => Ok(None),
        _ => Err("Could not verify the Google account switch. Check the selected provider and try again.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_drivers_only_block_a_possible_google_switch() {
        let mut source = Record::new();
        source.insert("providerInstanceId".into(), json!("first"));
        assert!(google_switch(&source, "other", Some("antigravity")).is_err());
        assert!(matches!(google_switch(&source, "other", None), Ok(None)));
        source.insert("driver".into(), json!("antigravity"));
        assert!(google_switch(&source, "other", None).is_err());
        assert!(matches!(google_switch(&source, "first", None), Ok(None)));
        assert!(matches!(
            google_switch(&source, "other", Some("codex")),
            Ok(None)
        ));
        source.insert("driver".into(), json!("codex"));
        assert!(matches!(
            google_switch(&source, "other", Some("antigravity")),
            Ok(None)
        ));
    }
}
