//! A usage-limit recovery as the read model holds it: the recovery a thread arms
//! (`OrchestrationV2LimitRecovery`, decoded from the thread's `limitRecovery`) and the candidate
//! `getLimitRecoveryCandidates` reads (`ProjectionLimitRecoveryCandidate`), and when the next one
//! is due (`earliest_wake`). The queries themselves stay in `tern-server-projection`.

use serde_json::{Map, Value};

use crate::shell::thread::{error_summary, failure};

/// `OrchestrationV2LimitRecovery` decoded from `thread.payload_json.limitRecovery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRecovery {
    pub request_id: Option<String>,
    pub run_id: String,
    pub reset_at: String,
    pub auto_resume: bool,
    pub snooze: Option<bool>,
}

impl LimitRecovery {
    /// Decodes a `limitRecovery` JSON object if it matches `OrchestrationV2LimitRecovery`.
    pub fn parse(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let run_id = obj.get("runId").and_then(Value::as_str)?.trim();
        if run_id.is_empty() {
            return None;
        }
        let reset_at = obj.get("resetAt").and_then(Value::as_str)?;
        let auto_resume = obj.get("autoResume").and_then(Value::as_bool)?;
        let request_id = match obj.get("requestId") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return None;
                }
                Some(trimmed.to_owned())
            }
            Some(_) => return None,
        };
        let snooze = match obj.get("snooze") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(flag)) => Some(*flag),
            Some(_) => return None,
        };
        Some(Self {
            request_id,
            run_id: run_id.to_owned(),
            reset_at: reset_at.to_owned(),
            auto_resume,
            snooze,
        })
    }
}

/// `ProjectionLimitRecoveryCandidate` returned by `getLimitRecoveryCandidates`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub last_error_class: String,
    pub usage_limit_reset_at: Option<String>,
    pub latest_run_id: String,
    pub latest_run_completed_at: Option<String>,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub settled_override: Option<String>,
    pub limit_recovery: Option<LimitRecovery>,
    pub snoozed_until: Option<String>,
}

fn opt_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl Candidate {
    /// The candidate a row of `getLimitRecoveryCandidates` names: a thread's payload, its latest
    /// run, that run's failed item and its session's last error. `None` for a row that does not
    /// decode or that stopped on something other than a usage limit.
    pub fn read(
        payload: &str,
        run_id: String,
        completed_at: Option<String>,
        failure_payload: &str,
        last_error: Option<&str>,
    ) -> Option<Self> {
        let Ok(Value::Object(thread)) = serde_json::from_str(payload) else {
            return None;
        };
        let id = opt_str(&thread, "id")?;
        let updated_at = opt_str(&thread, "updatedAt")?;
        let failure_item = failure(failure_payload).ok()?;
        let [_last_error, class, _code, reset_at] =
            error_summary(failure_item.as_ref(), last_error);
        if class.as_str() != Some("usage_limit") {
            return None;
        }
        let limit_recovery = match thread.get("limitRecovery") {
            None | Some(Value::Null) => None,
            Some(value) => Some(LimitRecovery::parse(value)?),
        };
        Some(Self {
            id,
            last_error_class: "usage_limit".to_owned(),
            usage_limit_reset_at: reset_at.as_str().map(str::to_owned),
            latest_run_id: run_id,
            latest_run_completed_at: completed_at,
            updated_at,
            archived_at: opt_str(&thread, "archivedAt"),
            settled_override: opt_str(&thread, "settledOverride"),
            limit_recovery,
            snoozed_until: opt_str(&thread, "snoozedUntil"),
        })
    }
}

/// The earlier of the next reset and the end of the next snooze, in whole epoch milliseconds.
pub fn earliest_wake(reset_ms: Option<f64>, snooze_ms: Option<f64>) -> Option<i64> {
    let earliest = [reset_ms, snooze_ms].into_iter().flatten().reduce(f64::min);
    earliest.map(|ms| ms.round() as i64)
}
