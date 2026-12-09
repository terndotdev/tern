//! The plans a turn shows (`emitClaudePlanProjection`): the plan `ExitPlanMode` proposes, as
//! its own row. A newer plan of the same kind replaces the one the thread showed before.
//!
//! Task lists (`TodoWrite` and the task tools) come with a later step.

use std::collections::HashSet;

use serde_json::json;
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::{ids, schema};

use super::state::ActiveTurn;
use super::text::native_ref;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::tool;

impl Session {
    /// Shows the plan `ExitPlanMode` proposed in call `native_item_id`.
    pub(crate) fn emit_proposed_plan(
        &self,
        turn: &mut ActiveTurn,
        native_item_id: &str,
        markdown: &str,
    ) {
        let updated_at = now();
        let projection_id = format!("proposed_plan:{native_item_id}");
        let run_id = turn.run_id().as_str().map(str::to_owned);
        let plan_id = turn
            .plan_ids
            .entry(projection_id.clone())
            .or_insert_with(|| {
                ids::allocate_plan(
                    turn.input["threadId"].as_str().unwrap_or_default(),
                    DRIVER,
                    run_id.as_deref(),
                )
            })
            .clone();
        let node_id = ids::provider_item_node(DRIVER, &projection_id);
        let reference = native_ref(native_item_id, "strong");
        let ordinal = turn.item_ordinal(&projection_id);
        let plan = schema::object(json!({
            "id": plan_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": node_id,
            "kind": "proposed_plan",
            "status": "active",
            "markdown": markdown,
        }));
        let node = schema::object(json!({
            "id": node_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "parentNodeId": turn.root_node_id(),
            "rootNodeId": turn.root_node_id(),
            "kind": "plan",
            "status": "completed",
            "countsForRun": false,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": null,
            "checkpointScopeId": null,
            "startedAt": updated_at,
            "completedAt": updated_at,
        }));
        let item = schema::object(json!({
            "id": ids::provider_item(DRIVER, &projection_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": node_id,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": ordinal,
            "status": "completed",
            "title": null,
            "startedAt": updated_at,
            "completedAt": updated_at,
            "updatedAt": updated_at,
            "type": "proposed_plan",
            "planId": plan_id,
            "markdown": markdown,
            "streaming": false,
        }));
        let key = format!("{}:proposed_plan", turn.thread_id());
        let mut plans = self
            .plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = plans.get(&key)
            && previous["id"] != plan["id"]
            && previous["status"] != "completed"
        {
            let mut superseded = previous.clone();
            superseded.insert("status".into(), json!("superseded"));
            self.emit(ProviderEvent::PlanUpdated {
                driver: DRIVER.into(),
                plan: schema::plan(&superseded),
            });
        }
        self.emit(ProviderEvent::NodeUpdated {
            driver: DRIVER.into(),
            node: schema::node(&node),
        });
        self.emit(ProviderEvent::PlanUpdated {
            driver: DRIVER.into(),
            plan: schema::plan(&plan),
        });
        self.emit_turn_item(item);
        plans.insert(key, plan);
    }

    /// A plan held with its call's frame shows once the frame does.
    pub(crate) fn release_held_plan(&self, turn: &mut ActiveTurn, native_item_id: &str) {
        if let Some(markdown) = turn.held_plans.remove(native_item_id) {
            self.emit_proposed_plan(turn, native_item_id, &markdown);
        }
    }
}

/// `heldToolUseIds`: the root calls in frames held for the echo.
pub(crate) fn held_tool_use_ids(turn: &ActiveTurn) -> HashSet<String> {
    turn.held_root_frames
        .iter()
        .filter(|frame| tool::parent_tool_use_id(frame).is_none())
        .flat_map(|frame| tool::tool_use_blocks(frame))
        .filter_map(|block| block["id"].as_str().map(str::to_owned))
        .collect()
}
