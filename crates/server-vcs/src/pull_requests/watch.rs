//! A pull request watch (`pullRequestWatch.ts`): what a read of the pull request tells the
//! thread that watches it (`evaluatePullRequestWatch`), and the wake it sends
//! (`pullRequestWatchMessage`, `pullRequestWatchEndMessage`, `combinePullRequestWatchWakes`).
//!
//! A watch wakes its thread on failed checks, passed required checks (and, once, on the other
//! checks still running when they passed), checks waiting for a maintainer, new comments or
//! reviews from someone else, a conflict, a rebase the base requires, a removal from the merge
//! queue, and a head with no checks after fifteen minutes on a host that always reports checks.
//! As many comment-only wakes in a row as the user set (`pullRequestWatchCommentLimit`) end it, so
//! two bots cannot wake each other forever.

use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

use super::{APP_NAME, date_parse, js_round, markup::snippet, utf16_prefix};

/// `PULL_REQUEST_WATCH_NO_CHECKS_MS`: how long a head may go without a check.
pub const NO_CHECKS_MS: f64 = 15.0 * 60_000.0;
const LISTED_ITEMS: usize = 10;

/// `ThreadPullRequestWatch`, as a link stores it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Watch {
    pub started_at: String,
    pub head_sha: Option<String>,
    pub failed_checks: Vec<String>,
    pub passed: bool,
    pub passed_checks: Vec<String>,
    pub owed_checks: Option<Vec<String>>,
    pub awaiting_approval: Option<Vec<String>>,
    pub approval_announced: Option<bool>,
    pub remarks_through: String,
    pub remark_ids: Vec<String>,
    pub conflicting: bool,
    pub rebase_required: Option<bool>,
    /// Absent, `null` (an empty baseline), or the last removal's id.
    pub merge_queue_removal_id: Option<Option<String>>,
    pub wakes: i64,
    pub awaiting_baseline: Option<String>,
    /// Absent, `null`, or since when the head has had no checks.
    pub checks_awaited_since: Option<Option<String>>,
    pub checks_pending: Option<bool>,
    pub until: Option<String>,
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn nullable_text(value: Option<&Value>) -> Option<Option<String>> {
    match value? {
        Value::Null => Some(None),
        Value::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

impl Watch {
    pub fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        let boolean = |key: &str| object.get(key).and_then(Value::as_bool);
        Some(Self {
            started_at: text("startedAt")?,
            head_sha: text("headSha"),
            failed_checks: strings(object.get("failedChecks"))?,
            passed: boolean("passed")?,
            passed_checks: strings(object.get("passedChecks")).unwrap_or_default(),
            owed_checks: strings(object.get("owedChecks")),
            awaiting_approval: strings(object.get("awaitingApproval")),
            approval_announced: boolean("approvalAnnounced"),
            remarks_through: text("remarksThrough")?,
            remark_ids: strings(object.get("remarkIds"))?,
            conflicting: boolean("conflicting")?,
            rebase_required: boolean("rebaseRequired"),
            merge_queue_removal_id: nullable_text(object.get("mergeQueueRemovalId")),
            wakes: object.get("wakes").and_then(Value::as_i64)?,
            awaiting_baseline: text("awaitingBaseline"),
            checks_awaited_since: nullable_text(object.get("checksAwaitedSince")),
            checks_pending: boolean("checksPending"),
            until: text("until"),
        })
    }

    /// The watch in `ThreadPullRequestWatch`'s field order.
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("startedAt".into(), json!(self.started_at));
        out.insert("headSha".into(), json!(self.head_sha));
        out.insert("failedChecks".into(), json!(self.failed_checks));
        out.insert("passed".into(), json!(self.passed));
        out.insert("passedChecks".into(), json!(self.passed_checks));
        if let Some(owed) = &self.owed_checks {
            out.insert("owedChecks".into(), json!(owed));
        }
        if let Some(awaiting) = &self.awaiting_approval {
            out.insert("awaitingApproval".into(), json!(awaiting));
        }
        if let Some(announced) = self.approval_announced {
            out.insert("approvalAnnounced".into(), json!(announced));
        }
        out.insert("remarksThrough".into(), json!(self.remarks_through));
        out.insert("remarkIds".into(), json!(self.remark_ids));
        out.insert("conflicting".into(), json!(self.conflicting));
        if let Some(rebase) = self.rebase_required {
            out.insert("rebaseRequired".into(), json!(rebase));
        }
        if let Some(id) = &self.merge_queue_removal_id {
            out.insert("mergeQueueRemovalId".into(), json!(id));
        }
        out.insert("wakes".into(), json!(self.wakes));
        if let Some(baseline) = &self.awaiting_baseline {
            out.insert("awaitingBaseline".into(), json!(baseline));
        }
        if let Some(since) = &self.checks_awaited_since {
            out.insert("checksAwaitedSince".into(), json!(since));
        }
        if let Some(pending) = self.checks_pending {
            out.insert("checksPending".into(), json!(pending));
        }
        if let Some(until) = &self.until {
            out.insert("until".into(), json!(until));
        }
        Value::Object(out)
    }
}

/// `PullRequestCheck`.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub name: String,
    pub status: String,
    pub url: Option<String>,
    pub required: bool,
    pub placeholder: bool,
}

impl Check {
    pub fn read(value: &Value) -> Option<Self> {
        Some(Self {
            name: value.get("name")?.as_str()?.to_owned(),
            status: value.get("status")?.as_str()?.to_owned(),
            url: value.get("url").and_then(Value::as_str).map(str::to_owned),
            required: value.get("required") == Some(&Value::Bool(true)),
            placeholder: value.get("placeholder") == Some(&Value::Bool(true)),
        })
    }

    fn failed(&self) -> bool {
        self.status == "failure" || self.status == "cancelled"
    }
}

/// `PullRequestComment`, as far as a watch reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Remark {
    pub id: String,
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub review_state: Option<String>,
}

impl Remark {
    pub fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            id: text("id")?,
            author: value
                .get("author")
                .and_then(|author| author.get("login"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            body: text("body")?,
            created_at: text("createdAt")?,
            edited_at: text("editedAt"),
            url: text("url"),
            path: text("path"),
            review_state: text("reviewState"),
        })
    }

    fn active_at(&self) -> &str {
        self.edited_at.as_deref().unwrap_or(&self.created_at)
    }
}

/// What of `PullRequestDetail` a watch reads.
#[derive(Debug, Clone, Default)]
pub struct Detail {
    pub checks_always_report: bool,
    pub head_sha: Option<String>,
    pub checks: Vec<Check>,
    pub mergeability: String,
    pub viewer: Option<String>,
    pub author: Option<String>,
    pub rebase_required: Option<bool>,
    pub merge_queue_removal: Option<MergeQueueRemoval>,
}

#[derive(Debug, Clone)]
pub struct MergeQueueRemoval {
    pub id: String,
    pub removed_at: String,
    pub reason: Option<String>,
}

impl Detail {
    pub fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            checks_always_report: value["capabilities"]["checksAlwaysReport"] == true,
            head_sha: text("headSha"),
            checks: value
                .get("checks")?
                .as_array()?
                .iter()
                .map(Check::read)
                .collect::<Option<_>>()?,
            mergeability: text("mergeability")?,
            viewer: text("viewer"),
            author: value["author"]["login"].as_str().map(str::to_owned),
            rebase_required: value.get("rebaseRequired").and_then(Value::as_bool),
            merge_queue_removal: value.get("mergeQueueRemoval").and_then(|removal| {
                Some(MergeQueueRemoval {
                    id: removal.get("id")?.as_str()?.to_owned(),
                    removed_at: removal.get("removedAt")?.as_str()?.to_owned(),
                    reason: removal
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            }),
        })
    }
}

/// `PullRequestWatchChange`.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    ChecksFailed(Vec<Check>),
    ChecksPassed { count: usize, required: bool },
    ChecksFinished { passed: usize, failing: Vec<Check> },
    ChecksAwaitingApproval(Vec<Check>),
    Remarks(Vec<Remark>),
    NoChecks { minutes: f64 },
    Conflicting,
    NeedsRebase,
    MergeQueueRemoved { reason: Option<String> },
}

/// `PullRequestWatchReport`.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub changes: Vec<Change>,
    pub next: Watch,
    pub exhausted: bool,
}

/// `workflowRunOf`: a GitHub Actions job's URL extends its workflow run's URL.
fn workflow_run_of(url: Option<&str>) -> Option<String> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed workflow path has literal separators and a digit repetition"
    )]
    static RUN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^.*/actions/runs/\d+").expect("a valid regex"));
    RUN.find(url?).map(|found| found.as_str().to_owned())
}

fn approval_key(check: &Check) -> String {
    workflow_run_of(check.url.as_deref()).unwrap_or_else(|| check.name.clone())
}

/// `isReviewAcknowledgement`: CodeRabbit's reply that it started a review asks nothing.
fn is_review_acknowledgement(remark: &Remark) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed acknowledgement pattern uses balanced groups and a supported Unicode letter class"
    )]
    static ACKNOWLEDGED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"<!-- This is an auto-generated reply by CodeRabbit -->[\s\S]*?<summary>[^\p{L}<]*Actions? performed</summary>\s*(?:<dl>\s*<dd>\s*<br>\s*)?(?:Full review|Review) triggered\.",
        )
        .expect("a valid regex")
    });
    let login = remark.author.as_deref().map(str::to_lowercase);
    login
        .as_deref()
        .map(|login| login.strip_suffix("[bot]").unwrap_or(login))
        == Some("coderabbitai")
        && ACKNOWLEDGED.is_match(&utf16_prefix(&remark.body, 1_000))
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// `Math.max` over JavaScript numbers: NaN wins.
fn js_max(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(f64::NEG_INFINITY, |max, value| {
        if max.is_nan() || value.is_nan() {
            f64::NAN
        } else {
            max.max(value)
        }
    })
}

/// `evaluatePullRequestWatch`: what a read tells the watch, and the watch after it. `remarks` is
/// `None` when the read could not establish every comment. `wake_limit` is how many wakes in a row
/// by comments alone end the watch (`PULL_REQUEST_WATCH_WAKE_LIMIT`).
pub fn evaluate(
    watch: &Watch,
    detail: &Detail,
    remarks: Option<&[Remark]>,
    now: i64,
    wake_limit: u32,
) -> Report {
    let now_ms = now as f64;
    let mut changes = Vec::new();
    // A read without a head says nothing about pushes, so it keeps the last known one.
    let head_sha = detail.head_sha.clone().or_else(|| watch.head_sha.clone());
    let head_moved = watch.head_sha.is_some() && head_sha != watch.head_sha;
    let checks_baseline = watch.awaiting_baseline.is_some() && !head_moved;

    let mut failed_checks = if head_moved {
        Vec::new()
    } else {
        watch.failed_checks.clone()
    };
    let mut passed = !head_moved && watch.passed;
    let mut passed_checks = if head_moved {
        Vec::new()
    } else {
        watch.passed_checks.clone()
    };
    let mut owed_checks = if head_moved {
        Vec::new()
    } else {
        watch.owed_checks.clone().unwrap_or_default()
    };
    let owed_before = owed_checks.clone();
    let mut awaiting_approval = if head_moved {
        Vec::new()
    } else {
        watch.awaiting_approval.clone().unwrap_or_default()
    };
    let mut approval_announced = !head_moved && watch.approval_announced.unwrap_or(false);
    let awaited_before_known = matches!(watch.checks_awaited_since, Some(Some(_)));
    let mut checks_pending = !head_moved && watch.checks_pending.unwrap_or(awaited_before_known);
    // An unavailable approval read cannot establish success or that no checks exist.
    let unread = detail.checks.iter().any(|check| check.placeholder);
    let checks: Vec<&Check> = detail.checks.iter().filter(|c| !c.placeholder).collect();
    let failed: Vec<&Check> = checks.iter().copied().filter(|c| c.failed()).collect();
    let awaiting: Vec<&Check> = checks
        .iter()
        .copied()
        .filter(|c| c.status == "action-required")
        .collect();
    let failed_before = failed_checks.clone();
    let newly_failed: Vec<Check> = failed
        .iter()
        .filter(|c| !failed_before.contains(&c.name))
        .map(|c| (*c).clone())
        .collect();
    if !checks.is_empty() {
        checks_pending = checks.iter().any(|c| c.status == "pending")
            || (checks_baseline && unread && watch.checks_pending == Some(true));
        if !newly_failed.is_empty() && (!checks_baseline || watch.checks_pending == Some(true)) {
            changes.push(Change::ChecksFailed(newly_failed.clone()));
        }
        if !approval_announced && !awaiting.is_empty() {
            if !checks_baseline {
                changes.push(Change::ChecksAwaitingApproval(
                    awaiting.iter().map(|c| (*c).clone()).collect(),
                ));
            }
            approval_announced = true;
        }
        failed_checks = failed.iter().map(|c| c.name.clone()).collect();

        let awaiting_now = unique(awaiting.iter().map(|c| approval_key(c)));
        let name_unfinished = |name: &str| {
            let matching: Vec<&&Check> = checks.iter().filter(|c| c.name == name).collect();
            matching.is_empty()
                || matching
                    .iter()
                    .any(|c| c.status == "pending" || c.status == "action-required")
        };
        let jobs_pending = checks.iter().any(|c| {
            c.status == "pending"
                && (c.url.is_none() || workflow_run_of(c.url.as_deref()).is_some())
        });
        let finished: Vec<Option<String>> = if jobs_pending {
            Vec::new()
        } else {
            checks
                .iter()
                .filter(|c| c.status != "action-required" && c.status != "pending")
                .map(|c| workflow_run_of(c.url.as_deref()))
                .collect()
        };
        let mut next_awaiting = awaiting_now.clone();
        for key in &awaiting_approval {
            if awaiting_now.contains(key) {
                continue;
            }
            let keep = if workflow_run_of(Some(key)).as_deref() == Some(key.as_str()) {
                !finished.contains(&Some(key.clone()))
            } else {
                name_unfinished(key)
            };
            if keep {
                next_awaiting.push(key.clone());
            }
        }
        awaiting_approval = next_awaiting;
    }
    let required: Vec<&Check> = checks.iter().copied().filter(|c| c.required).collect();
    let gate: Vec<&Check> = if required.is_empty() {
        checks.clone()
    } else {
        required.clone()
    };
    let passed_now =
        awaiting_approval.is_empty() && gate.iter().all(|c| c.status != "pending" && !c.failed());
    if !checks.is_empty() && !(unread && passed_now) {
        let gate_names: Vec<String> = gate.iter().map(|c| c.name.clone()).collect();
        let told = if passed && passed_checks.is_empty() {
            gate_names.clone()
        } else {
            passed_checks.clone()
        };
        let gate_grew = gate_names.iter().any(|name| !told.contains(name));
        let owed: Vec<String> = if passed_now && passed {
            checks
                .iter()
                .filter(|c| !c.required && owed_checks.contains(&c.name))
                .map(|c| c.name.clone())
                .collect()
        } else {
            Vec::new()
        };
        let settled = failed.is_empty()
            && awaiting_approval.is_empty()
            && checks.iter().all(|c| c.status != "pending");
        owed_checks = owed.clone();
        if passed_now && (!passed || gate_grew) {
            if !checks_baseline || (watch.checks_pending == Some(true) && settled) {
                changes.push(Change::ChecksPassed {
                    count: gate.len(),
                    required: !required.is_empty(),
                });
            }
            owed_checks = if required.is_empty() {
                Vec::new()
            } else {
                checks
                    .iter()
                    .filter(|c| !c.required && c.status == "pending")
                    .map(|c| c.name.clone())
                    .collect()
            };
        } else if settled && !owed.is_empty() {
            changes.push(Change::ChecksPassed {
                count: checks.len(),
                required: false,
            });
            owed_checks = Vec::new();
        } else if gate.iter().any(|c| c.failed()) {
            let rerun = failed_before
                .iter()
                .any(|name| !failed_checks.contains(name));
            let running = unread
                || !awaiting_approval.is_empty()
                || checks
                    .iter()
                    .any(|c| c.status == "pending" || c.status == "action-required");
            if running {
                if !owed_before.is_empty() || rerun || !newly_failed.is_empty() {
                    owed_checks = failed_checks.clone();
                }
            } else if !owed_before.is_empty() || rerun {
                changes.push(Change::ChecksFinished {
                    passed: checks.iter().filter(|c| c.status == "success").count(),
                    failing: failed.iter().map(|c| (*c).clone()).collect(),
                });
            }
        }
        passed = passed_now;
        passed_checks = if !passed_now {
            Vec::new()
        } else if !required.is_empty() {
            gate_names
        } else {
            unique(told.into_iter().chain(gate_names))
        };
    }

    let awaited_before = if head_moved || watch.awaiting_baseline.as_deref() == Some("all") {
        Some(tern_server_wire::time::iso(now))
    } else {
        watch.checks_awaited_since.clone().flatten()
    };
    let mut checks_awaited_since = if checks.is_empty() {
        awaited_before
    } else {
        None
    };
    let awaited_ms = checks_awaited_since
        .as_deref()
        .map_or(0.0, |since| now_ms - date_parse(since));
    if !unread && awaited_ms >= NO_CHECKS_MS {
        if detail.checks_always_report {
            changes.push(Change::NoChecks {
                minutes: js_round(awaited_ms / 60_000.0),
            });
        }
        checks_awaited_since = None;
        checks_pending = false;
    } else if checks_awaited_since.is_some() {
        checks_pending = true;
    }

    let own = detail
        .viewer
        .clone()
        .or_else(|| detail.author.clone())
        .map(|login| login.to_lowercase());
    let through = date_parse(&watch.remarks_through);
    let fresh: Vec<&Remark> = remarks
        .unwrap_or(&[])
        .iter()
        .filter(|remark| {
            let at = date_parse(remark.active_at());
            (at > through || (at == through && !watch.remark_ids.contains(&remark.id)))
                && remark.author.as_deref().map(str::to_lowercase) != own
        })
        .collect();
    let actionable: Vec<Remark> = fresh
        .iter()
        .filter(|remark| !is_review_acknowledgement(remark))
        .map(|remark| (*remark).clone())
        .collect();
    if !actionable.is_empty() {
        changes.push(Change::Remarks(actionable));
    }
    let latest =
        js_max(std::iter::once(through).chain(fresh.iter().map(|r| date_parse(r.active_at()))));
    let at_latest: Vec<&&Remark> = fresh
        .iter()
        .filter(|r| date_parse(r.active_at()) == latest)
        .collect();
    let unchanged = latest == through;
    let remarks_through = if unchanged {
        watch.remarks_through.clone()
    } else {
        at_latest.first().map_or_else(
            || watch.remarks_through.clone(),
            |r| r.active_at().to_owned(),
        )
    };
    let mut remark_ids = if unchanged {
        watch.remark_ids.clone()
    } else {
        Vec::new()
    };
    remark_ids.extend(at_latest.iter().map(|r| r.id.clone()));

    let told_conflict = !head_moved && watch.conflicting;
    let whole_baseline = watch.awaiting_baseline.as_deref() == Some("all");
    if !whole_baseline && detail.mergeability == "conflicting" && !told_conflict {
        changes.push(Change::Conflicting);
    }
    let told_rebase = !head_moved && watch.rebase_required == Some(true);
    if !whole_baseline && detail.rebase_required == Some(true) && !told_rebase {
        changes.push(Change::NeedsRebase);
    }
    let rebase_required = detail.rebase_required.or(watch.rebase_required);
    // "unknown" is a host still computing after a push; only a clean answer clears a conflict.
    let conflicting = if detail.mergeability == "unknown" {
        told_conflict
    } else {
        detail.mergeability == "conflicting"
    };

    if let Some(removal) = &detail.merge_queue_removal {
        let known = watch.merge_queue_removal_id.clone().flatten();
        let started = (date_parse(&watch.started_at) / 1000.0).floor() * 1000.0;
        if removal.reason.as_deref() != Some("merged")
            && Some(&removal.id) != known.as_ref()
            && (watch.merge_queue_removal_id.is_some()
                || date_parse(&removal.removed_at) >= started)
        {
            changes.push(Change::MergeQueueRemoved {
                reason: removal.reason.clone(),
            });
        }
    }
    let merge_queue_removal_id = detail
        .merge_queue_removal
        .as_ref()
        .map(|removal| removal.id.clone())
        .or_else(|| watch.merge_queue_removal_id.clone().flatten());

    let comments_only =
        !changes.is_empty() && changes.iter().all(|c| matches!(c, Change::Remarks(_)));
    let progress = head_moved || (!changes.is_empty() && !comments_only);
    let wakes = if progress { 0 } else { watch.wakes } + i64::from(comments_only);
    let keeps_baseline =
        checks_baseline && (unread || (detail.head_sha.is_none() && checks.is_empty()));
    Report {
        changes,
        next: Watch {
            started_at: watch.started_at.clone(),
            head_sha,
            failed_checks,
            passed,
            passed_checks,
            owed_checks: Some(owed_checks),
            awaiting_approval: Some(awaiting_approval),
            approval_announced: Some(approval_announced),
            remarks_through,
            remark_ids,
            conflicting,
            rebase_required,
            merge_queue_removal_id: Some(merge_queue_removal_id),
            wakes,
            awaiting_baseline: keeps_baseline.then(|| "checks".to_owned()),
            checks_awaited_since: Some(checks_awaited_since),
            checks_pending: Some(checks_pending),
            until: watch.until.clone(),
        },
        exhausted: comments_only && wakes >= i64::from(wake_limit),
    }
}

/// A wake's text and its notification (`OrchestrationV2Notification`).
#[derive(Debug, Clone, PartialEq)]
pub struct Wake {
    pub text: String,
    pub notification: Value,
}

impl Wake {
    pub fn outcome(&self) -> &str {
        self.notification["outcome"].as_str().unwrap_or_default()
    }

    pub fn summary(&self) -> &str {
        self.notification["summary"].as_str().unwrap_or_default()
    }
}

fn notification(outcome: &str, summary: String) -> Value {
    json!({ "source": { "kind": "monitor" }, "outcome": outcome, "summary": summary })
}

fn listed<T>(items: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    let mut lines: Vec<String> = items.iter().take(LISTED_ITEMS).map(line).collect();
    if items.len() > LISTED_ITEMS {
        lines.push(format!("  - and {} more", items.len() - LISTED_ITEMS));
    }
    lines
}

fn failed_check_line(check: &Check) -> String {
    format!(
        "  - {}{}{}",
        check.name,
        if check.status == "failure" {
            String::new()
        } else {
            format!(" ({})", check.status)
        },
        check
            .url
            .as_deref()
            .filter(|url| !url.is_empty())
            .map(|url| format!(" {url}"))
            .unwrap_or_default()
    )
}

fn change_lines(change: &Change, base_branch: &str, commit: &str) -> Vec<String> {
    match change {
        Change::ChecksFailed(failed) => {
            let mut lines = vec![format!("- Checks failed{commit}:")];
            lines.extend(listed(failed, failed_check_line));
            lines
        }
        Change::ChecksFinished { passed, failing } => {
            let mut lines = vec![format!(
                "- Every check has finished{commit}: {passed} passed, {} still failing:",
                failing.len()
            )];
            lines.extend(listed(failing, failed_check_line));
            lines
        }
        Change::ChecksAwaitingApproval(checks) => {
            let mut lines = vec![format!(
                "- Checks are waiting for approval or action from a maintainer{commit}:"
            )];
            lines.extend(listed(checks, |check| {
                format!(
                    "  - {}{}",
                    check.name,
                    check
                        .url
                        .as_deref()
                        .filter(|url| !url.is_empty())
                        .map(|url| format!(" {url}"))
                        .unwrap_or_default()
                )
            }));
            lines
        }
        Change::ChecksPassed { count, required } => vec![format!(
            "- All {count} {}{} passed{commit}.",
            if *required { "required " } else { "" },
            if *count == 1 { "check" } else { "checks" }
        )],
        Change::Remarks(remarks) => {
            let mut lines = vec![format!(
                "- {} new {}:",
                remarks.len(),
                if remarks.len() == 1 {
                    "comment"
                } else {
                    "comments"
                }
            )];
            lines.extend(listed(remarks, |remark| {
                let place = remark
                    .path
                    .as_deref()
                    .map(|path| format!(" on {path}"))
                    .unwrap_or_default();
                let body = snippet(&remark.body);
                let said = if body.is_empty() {
                    remark
                        .review_state
                        .clone()
                        .unwrap_or_else(|| "reviewed".to_owned())
                } else {
                    format!("\"{body}\"")
                };
                format!(
                    "  - {}{place}: {said}{}",
                    remark.author.as_deref().unwrap_or("someone"),
                    remark
                        .url
                        .as_deref()
                        .filter(|url| !url.is_empty())
                        .map(|url| format!(" {url}"))
                        .unwrap_or_default()
                )
            }));
            lines
        }
        Change::NoChecks { minutes } => vec![format!(
            "- No checks have reported{commit} after {minutes} minutes. None may be configured to run on this change."
        )],
        Change::NeedsRebase => vec![format!(
            "- The branch requires a rebase onto {base_branch}."
        )],
        Change::Conflicting => vec![format!("- The branch now conflicts with {base_branch}.")],
        Change::MergeQueueRemoved { reason } => vec![format!(
            "- It was removed from the merge queue without merging{}.",
            reason
                .as_deref()
                .map(|reason| format!(": {reason}"))
                .unwrap_or_default()
        )],
    }
}

fn summary_of(change: &Change) -> &'static str {
    match change {
        Change::ChecksFailed(_) => "checks failed",
        Change::ChecksPassed { .. } => "checks passed",
        Change::ChecksFinished { .. } => "checks finished",
        Change::ChecksAwaitingApproval(_) => "checks await approval",
        Change::Remarks(_) => "new comments",
        Change::NoChecks { .. } => "no checks reported",
        Change::Conflicting => "merge conflict",
        Change::NeedsRebase => "rebase required",
        Change::MergeQueueRemoved { .. } => "removed from merge queue",
    }
}

/// `WATCHING_CLOSING`.
pub fn watching_closing() -> String {
    format!(
        "Look into each item and act on it as your task requires. This PR stays linked and watched, so do not link, watch, or list it again. End your turn when you are done, and {APP_NAME} wakes you on the next change. When you hand the work back to the user, call unwatch_pull_request first so the thread returns to their inbox."
    )
}

/// `WATCHING_CLOSING_PLURAL`.
fn watching_closing_plural() -> String {
    format!(
        "Look into each item and act on it as your task requires. Each PR {APP_NAME} still watches stays linked and watched, so do not link, watch, or list them again. End your turn when you are done, and {APP_NAME} wakes you on the next change. When you hand the work back to the user, call unwatch_pull_request for each first so the thread returns to their inbox."
    )
}

/// `pullRequestWatchMessage`: the wake for what a read found.
pub fn message(
    number: u64,
    url: &str,
    base_branch: &str,
    head_sha: Option<&str>,
    report: &Report,
) -> Wake {
    let commit = head_sha
        .map(|sha| format!(" on {}", utf16_prefix(sha, 7)))
        .unwrap_or_default();
    let mut lines = vec![format!(
        "Update on pull request #{number} ({url}), which {APP_NAME} is watching for you:"
    )];
    for change in &report.changes {
        lines.extend(change_lines(change, base_branch, &commit));
    }
    lines.push(String::new());
    lines.push(if report.exhausted {
        // As many as there were: more than the limit, if that was lowered meanwhile.
        let wakes = report.next.wakes;
        let updates = if wakes == 1 {
            "a comment-only update".to_owned()
        } else {
            format!("{wakes} comment-only updates in a row")
        };
        format!(
            "{APP_NAME} stopped watching after {updates}. Call watch_pull_request to watch it again."
        )
    } else {
        watching_closing()
    });
    let failed = report.changes.iter().any(|change| {
        matches!(
            change,
            Change::ChecksFailed(_)
                | Change::ChecksFinished { .. }
                | Change::Conflicting
                | Change::NeedsRebase
                | Change::MergeQueueRemoved { .. }
        )
    });
    let mut summary: Vec<&str> = report.changes.iter().map(summary_of).collect();
    if report.exhausted {
        summary.push("stopped watching");
    }
    let outcome = if failed {
        "failed"
    } else if report
        .changes
        .iter()
        .all(|change| matches!(change, Change::ChecksPassed { .. }))
    {
        "completed"
    } else {
        "updated"
    };
    Wake {
        text: lines.join("\n"),
        notification: notification(outcome, format!("#{number}: {}", summary.join(", "))),
    }
}

/// `pullRequestWatchEndMessage`: the wake when the pull request merged or closed. `detail` is the
/// read's detail or the link's snapshot (`state`, `baseBranch`, `mergeCommitSha`, `mergedBy`).
pub fn end_message(number: u64, url: &str, detail: &Value) -> Wake {
    let merged = detail["state"] == "merged";
    let how = if merged {
        format!(
            "was merged into {}{}{}",
            detail["baseBranch"].as_str().unwrap_or_default(),
            detail["mergedBy"]["login"]
                .as_str()
                .map(|login| format!(" by {login}"))
                .unwrap_or_default(),
            detail["mergeCommitSha"]
                .as_str()
                .filter(|sha| !sha.is_empty())
                .map(|sha| format!(" as {}", utf16_prefix(sha, 7)))
                .unwrap_or_default()
        )
    } else {
        "was closed without merging".to_owned()
    };
    let mut text =
        format!("Pull request #{number} ({url}) {how}, so {APP_NAME} stopped watching it.");
    if !merged {
        text.push_str(" If it is reopened, call watch_pull_request to watch it again.");
    }
    Wake {
        text,
        notification: notification(
            if merged { "completed" } else { "updated" },
            format!(
                "#{number}: {}, stopped watching",
                if merged { "merged" } else { "closed" }
            ),
        ),
    }
}

/// `combinePullRequestWatchWakes`: one wake for news on several pull requests, with the closing
/// instructions said once.
pub fn combine(wakes: &[Wake]) -> Wake {
    if wakes.len() == 1 {
        return wakes[0].clone();
    }
    let closing = format!("\n\n{}", watching_closing());
    let watching = wakes.iter().any(|wake| wake.text.ends_with(&closing));
    let mut parts: Vec<String> = wakes
        .iter()
        .map(|wake| {
            wake.text
                .strip_suffix(&closing)
                .unwrap_or(&wake.text)
                .to_owned()
        })
        .collect();
    if watching {
        parts.push(watching_closing_plural());
    }
    let outcomes: Vec<&str> = wakes.iter().map(Wake::outcome).collect();
    let outcome = if outcomes.contains(&"failed") {
        "failed"
    } else if outcomes.iter().all(|outcome| *outcome == "completed") {
        "completed"
    } else {
        "updated"
    };
    Wake {
        text: parts.join("\n\n"),
        notification: notification(
            outcome,
            wakes
                .iter()
                .map(Wake::summary)
                .collect::<Vec<_>>()
                .join("; "),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_watch() -> Watch {
        Watch {
            started_at: "2026-12-06T00:00:00.000Z".into(),
            remarks_through: "2026-12-06T00:00:00.000Z".into(),
            awaiting_baseline: Some("all".into()),
            ..Watch::default()
        }
    }

    fn check(name: &str, status: &str) -> Check {
        Check {
            name: name.into(),
            status: status.into(),
            url: None,
            required: false,
            placeholder: false,
        }
    }

    fn detail(checks: Vec<Check>) -> Detail {
        Detail {
            head_sha: Some("abcdef1234".into()),
            checks,
            mergeability: "mergeable".into(),
            viewer: Some("octo".into()),
            ..Detail::default()
        }
    }

    const NOW: i64 = 1_796_515_200_000;

    #[test]
    fn the_first_read_is_a_baseline_and_later_failures_wake() {
        let first = evaluate(
            &fresh_watch(),
            &detail(vec![check("ci", "pending")]),
            Some(&[]),
            NOW,
            10,
        );
        assert!(first.changes.is_empty());
        assert_eq!(first.next.checks_pending, Some(true));
        let failed = evaluate(
            &first.next,
            &detail(vec![check("ci", "failure")]),
            Some(&[]),
            NOW,
            10,
        );
        assert_eq!(
            failed.changes,
            vec![Change::ChecksFailed(vec![check("ci", "failure")])]
        );
        let passed = evaluate(
            &failed.next,
            &detail(vec![check("ci", "success")]),
            Some(&[]),
            NOW,
            10,
        );
        assert_eq!(
            passed.changes,
            vec![Change::ChecksPassed {
                count: 1,
                required: false
            }]
        );
    }

    #[test]
    fn comment_wakes_stop_at_the_limit() {
        let mut watch = evaluate(&fresh_watch(), &detail(vec![]), Some(&[]), NOW, 10).next;
        let remark = Remark {
            id: "c1".into(),
            author: Some("reviewer".into()),
            body: "Please fix".into(),
            created_at: "2026-12-06T00:05:00Z".into(),
            edited_at: None,
            url: None,
            path: None,
            review_state: None,
        };
        for (wakes, limit, ends) in [
            (9, 10, Some("after 10 comment-only updates in a row.")),
            (8, 10, None),
            (0, 1, Some("after a comment-only update.")),
            (98, 100, None),
            // The limit was lowered since the last one.
            (7, 3, Some("after 8 comment-only updates in a row.")),
        ] {
            watch.wakes = wakes;
            let remarks = [remark.clone()];
            let report = evaluate(&watch, &detail(vec![]), Some(&remarks), NOW, limit);
            assert_eq!(report.exhausted, ends.is_some(), "{wakes} of {limit}");
            let wake = message(12, "https://x/pull/12", "main", Some("abcdef1234"), &report);
            let ended = wake.text.contains("stopped watching");
            assert_eq!(ended, ends.is_some(), "{wakes} of {limit}");
            assert!(
                ends.is_none_or(|ends| wake.text.contains(ends)),
                "{}",
                wake.text
            );
        }
    }
}
