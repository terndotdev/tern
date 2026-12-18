//! A usage-limit recovery as the read model holds it: the recovery a thread arms
//! (`OrchestrationV2LimitRecovery`, decoded from the thread's `limitRecovery`) and the candidate
//! `getLimitRecoveryCandidates` reads (`ProjectionLimitRecoveryCandidate`). The query itself stays
//! in `tern-server-projection`.

use serde_json::Value;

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
