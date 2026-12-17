//! The agent's plans (`emitPlan`): each plan keeps the turn it first showed in, and shows as a
//! plan item, or as a proposed plan when it is markdown or a file.

use serde_json::{Value, json};
use tern_server_acp_core::model::{AcpPlanStepStatus, AcpPlanUpdate};
use tern_server_provider::ids;
use tern_server_wire::uri::encode_uri_component;

use super::state::{PlanOrigin, PlanState, State};
use super::{NativeIds, Session, now};
use crate::adapter::schema::object;
use crate::adapter::tool_item::non_empty_text;

impl Session {
    /// `emitPlan`.
    pub(crate) fn emit_plan(
        &self,
        state: &mut State,
        update: &AcpPlanUpdate,
        session_scoped: bool,
    ) {
        self.close_text_streams(state);
        let ids = NativeIds::of(self, state);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native_plan_id = plan_id(update);
        let session_id = turn.native_thread_id.clone();
        let existing = if session_scoped {
            state
                .plans_by_session
                .get(&session_id)
                .and_then(|plans| plans.get(native_plan_id))
                .cloned()
        } else {
            turn.plans.get(native_plan_id).cloned()
        };
        if matches!(update, AcpPlanUpdate::Removed { .. }) && existing.is_none() {
            return;
        }
        let now = now();
        let mut plan_state = match existing {
            Some(existing) => existing,
            None => {
                let native_item_id = format!(
                    "{}:plan:{}",
                    turn.native_turn_id,
                    encode_uri_component(native_plan_id)
                );
                PlanState {
                    id: ids::allocate_plan(turn.thread_id(), self.driver, turn.run_id().as_str()),
                    started_at: now.clone(),
                    origin: PlanOrigin {
                        run_id: turn.run_id().clone(),
                        root_node_id: turn.root_node_id().to_owned(),
                        provider_thread_id: turn.provider_thread_id().to_owned(),
                        provider_turn_id: turn.provider_turn_id.clone(),
                        ordinal: turn.item_ordinal(&native_item_id),
                        native_item_id,
                    },
                    latest: None,
                }
            }
        };
        let origin = plan_state.origin.clone();
        let node_id = ids.node(&origin.native_item_id);
        let base = json!({
            "id": plan_state.id,
            "threadId": turn.thread_id(),
            "runId": origin.run_id,
            "nodeId": node_id,
        });
        let plan = match update {
            AcpPlanUpdate::Removed { .. } => {
                let Some(mut latest) = plan_state.latest.clone() else {
                    return;
                };
                latest.insert("status".into(), json!("superseded"));
                latest
            }
            AcpPlanUpdate::Items {
                plan, explanation, ..
            } => {
                let steps: Vec<Value> = plan
                    .iter()
                    .enumerate()
                    .filter(|(_, step)| step.status != AcpPlanStepStatus::Cancelled)
                    .map(|(index, step)| {
                        json!({
                            "id": format!("acp-step-{}", index + 1),
                            "text": non_empty_text(Some(&json!(step.step)), &format!("Step {}", index + 1)),
                            "status": match step.status {
                                AcpPlanStepStatus::InProgress => "running",
                                AcpPlanStepStatus::Completed => "completed",
                                _ => "pending",
                            },
                        })
                    })
                    .collect();
                let completed =
                    !plan.is_empty() && steps.iter().all(|step| step["status"] == "completed");
                let mut plan = object(base);
                plan.insert(
                    "status".into(),
                    json!(if completed { "completed" } else { "active" }),
                );
                plan.insert("kind".into(), json!("todo_list"));
                plan.insert("steps".into(), json!(steps));
                if let Some(Some(explanation)) = explanation {
                    plan.insert("explanation".into(), json!(explanation));
                }
                plan
            }
            other => {
                let markdown = match other {
                    AcpPlanUpdate::Markdown { markdown, .. } => markdown.clone(),
                    AcpPlanUpdate::File { uri, .. } => format!("Plan file: {uri}"),
                    AcpPlanUpdate::Unknown { content_type, .. } => {
                        format!("[Unsupported ACP plan content: {content_type}]")
                    }
                    _ => String::new(),
                };
                let mut plan = object(base);
                plan.insert("status".into(), json!("active"));
                plan.insert("kind".into(), json!("proposed_plan"));
                plan.insert("markdown".into(), json!(markdown));
                plan
            }
        };
        plan_state.latest = Some(plan.clone());
        let started_at = plan_state.started_at.clone();
        if session_scoped {
            state
                .plans_by_session
                .entry(session_id)
                .or_default()
                .insert(native_plan_id.to_owned(), plan_state.clone());
        } else if let Some(turn) = state.active_turn.as_mut() {
            turn.plans
                .insert(native_plan_id.to_owned(), plan_state.clone());
        }
        let completed = plan["status"] == "completed" || plan["status"] == "superseded";
        let todo = plan["kind"] == "todo_list";
        let reference = self.native_ref(&origin.native_item_id, "weak");
        let completed_at = if completed { json!(now) } else { Value::Null };
        let thread_id = self.thread_id_of(state);
        self.emit_node(&object(json!({
            "id": node_id,
            "threadId": thread_id,
            "runId": origin.run_id,
            "parentNodeId": origin.root_node_id,
            "rootNodeId": origin.root_node_id,
            "kind": if todo { "todo_list" } else { "plan" },
            "status": if completed { "completed" } else { "running" },
            "countsForRun": false,
            "providerThreadId": origin.provider_thread_id,
            "providerTurnId": origin.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": null,
            "checkpointScopeId": null,
            "startedAt": started_at,
            "completedAt": completed_at,
        })));
        self.emit(tern_server_provider::ProviderEvent::PlanUpdated {
            driver: self.driver.into(),
            plan: crate::adapter::schema::plan(&plan),
        });
        let mut item = object(json!({
            "id": ids.turn_item(&origin.native_item_id),
            "threadId": thread_id,
            "runId": origin.run_id,
            "nodeId": node_id,
            "providerThreadId": origin.provider_thread_id,
            "providerTurnId": origin.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": origin.ordinal,
            "status": if completed { "completed" } else { "running" },
            "title": null,
            "startedAt": started_at,
            "completedAt": completed_at,
            "updatedAt": now,
        }));
        if todo {
            item.insert("type".into(), json!("todo_list"));
            item.insert("planId".into(), json!(plan_state.id));
            item.insert("steps".into(), plan["steps"].clone());
            if let Some(explanation) = plan.get("explanation") {
                item.insert("explanation".into(), explanation.clone());
            }
        } else {
            item.insert("type".into(), json!("proposed_plan"));
            item.insert("planId".into(), json!(plan_state.id));
            item.insert("markdown".into(), plan["markdown"].clone());
            item.insert("streaming".into(), json!(!completed));
        }
        self.emit_turn_item(&item);
    }

    /// The active turn's app thread.
    fn thread_id_of(&self, state: &State) -> String {
        state
            .active_turn
            .as_ref()
            .map(|turn| turn.thread_id().to_owned())
            .unwrap_or_else(|| self.thread_id().to_owned())
    }
}

/// The plan's native id.
fn plan_id(update: &AcpPlanUpdate) -> &str {
    match update {
        AcpPlanUpdate::Items { native_plan_id, .. }
        | AcpPlanUpdate::Markdown { native_plan_id, .. }
        | AcpPlanUpdate::File { native_plan_id, .. }
        | AcpPlanUpdate::Unknown { native_plan_id, .. }
        | AcpPlanUpdate::Removed { native_plan_id } => native_plan_id,
    }
}
