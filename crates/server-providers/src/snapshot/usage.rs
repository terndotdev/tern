//! A usage read applied to the snapshot (`applyUsageLimitsProbe`).

use std::time::Instant;

use serde_json::Value;

use super::{
    ManagedSnapshot, State, UsageLabel, auth_text, differs, lock, lowercase, set_auth_text,
};
use crate::usage_limits;

impl ManagedSnapshot {
    /// Reads the usage limits and applies them, unless the instance changed account, was turned
    /// off or signed out while they were read.
    pub(super) async fn apply_usage_probe(&self, since: Option<Instant>) {
        let before = self.get();
        if !self.can_refresh_usage(&before) {
            return;
        }
        let probe = self.check.check_usage().await;
        if probe.limits.is_none() {
            return;
        }
        let next = {
            let mut state = lock(&self.state);
            if state.reported_usage_since(since) {
                return;
            }
            let Some((snapshot, label)) = after_usage_probe(&state, &before, &probe) else {
                return;
            };
            state.snapshot = snapshot.clone();
            state.usage_label = label;
            snapshot
        };
        self.publish(next);
    }
}

/// The snapshot and usage label a usage read leaves, or none when it changes nothing.
///
/// A read that found another account takes its limits whole and that account's email, workspace
/// and plan; otherwise it fills only what the snapshot lacks, and a failed read keeps the last
/// good limits.
fn after_usage_probe(
    state: &State,
    before: &Value,
    probe: &super::UsageProbe,
) -> Option<(Value, UsageLabel)> {
    let current = &state.snapshot;
    if current["enabled"] != true || auth_text(current, "status") == Some("unauthenticated") {
        return None;
    }
    let concurrent_switch = differs(
        lowercase(auth_text(current, "email")).as_deref(),
        lowercase(auth_text(before, "email")).as_deref(),
    ) || differs(
        auth_text(current, "workspaceId"),
        auth_text(before, "workspaceId"),
    );
    if concurrent_switch {
        return None;
    }
    let has_auth = probe.email.is_some() || probe.workspace_id.is_some() || probe.label.is_some();
    let switched = has_auth
        && (differs(
            lowercase(probe.email.as_deref()).as_deref(),
            lowercase(auth_text(current, "email")).as_deref(),
        ) || differs(
            probe.workspace_id.as_deref(),
            auth_text(current, "workspaceId"),
        ));
    let limits = if switched {
        probe.limits.clone()
    } else {
        usage_limits::resolve_after_probe(usage_limits::limits_of(current), probe.limits.as_ref())
    };
    let mut snapshot = current.clone();
    if switched {
        for key in ["email", "workspaceId", "label"] {
            set_auth_text(&mut snapshot, key, None);
        }
        set_auth_text(&mut snapshot, "email", probe.email.as_deref());
        set_auth_text(&mut snapshot, "workspaceId", probe.workspace_id.as_deref());
        set_auth_text(&mut snapshot, "label", probe.label.as_deref());
    } else if has_auth {
        let email = auth_text(current, "email")
            .or(probe.email.as_deref())
            .map(str::to_owned);
        let workspace = auth_text(current, "workspaceId")
            .or(probe.workspace_id.as_deref())
            .map(str::to_owned);
        let label = probe
            .label
            .as_deref()
            .or(auth_text(current, "label"))
            .map(str::to_owned);
        if email.is_some() {
            set_auth_text(&mut snapshot, "email", email.as_deref());
        }
        if workspace.is_some() {
            set_auth_text(&mut snapshot, "workspaceId", workspace.as_deref());
        }
        if label.is_some() {
            set_auth_text(&mut snapshot, "label", label.as_deref());
        }
    }
    usage_limits::set_limits(&mut snapshot, limits);
    let usage_label = if switched {
        None
    } else {
        probe
            .label
            .clone()
            .map(Some)
            .or_else(|| state.usage_label.clone())
    };
    if snapshot == *current && usage_label == state.usage_label {
        return None;
    }
    Some((snapshot, usage_label))
}
