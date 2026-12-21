use serde_json::{Value, json};
use tern_server_provider::{ProviderEvent, ids};

use super::{Access, DRIVER, Turn, map, native_ref};

impl Turn {
    pub(crate) fn active_native_id(&self, provider_turn_id: &str) -> Option<&str> {
        (!self.terminal && self.provider_turn_id == provider_turn_id)
            .then_some(self.native_id.as_str())
    }

    pub(crate) fn owns_request(&self, native_turn_id: Option<&str>) -> bool {
        !self.terminal && native_turn_id.is_none_or(|id| id == self.native_id)
    }

    pub(crate) fn has_native_id(&self, native_id: &str) -> bool {
        self.native_id == native_id
    }

    pub(crate) fn access(&self) -> Access {
        self.context.access
    }

    pub(crate) fn provider_id(&self) -> &str {
        &self.provider_turn_id
    }

    pub(crate) fn request_events(
        &mut self,
        capability: Value,
        request_id: &str,
        native_item: &str,
        native_request: &str,
        kind: &str,
        fields: Value,
    ) -> Vec<ProviderEvent> {
        let now = format!("{:.3}", jiff::Timestamp::now());
        let question = kind == "user_input";
        let (item_key, node, card, parent, category) = if question {
            (
                native_item.to_owned(),
                ids::provider_item_node(DRIVER, native_item),
                ids::provider_item(DRIVER, native_item),
                self.context.root_node_id.clone(),
                "user_input_request",
            )
        } else {
            (
                format!("{native_item}:approval:{native_request}"),
                ids::runtime_request_node(request_id),
                ids::runtime_request_item(request_id),
                ids::provider_item_node(DRIVER, native_item),
                "approval_request",
            )
        };
        let ordinal = self.item(&item_key, &now).ordinal;
        let context = &self.context;
        let request = json!({
            "id": request_id, "nodeId": node, "providerTurnId": self.provider_turn_id,
            "nativeRequestRef": native_ref(native_request), "kind": kind, "status": "pending",
            "responseCapability": capability,
            "createdAt": now, "resolvedAt": null,
        });
        let mut item = map(json!({
            "id": card, "threadId": context.thread_id, "runId": context.run_id,
            "nodeId": node, "providerThreadId": context.provider_thread_id,
            "providerTurnId": self.provider_turn_id, "nativeItemRef": native_ref(native_item),
            "parentItemId": null, "ordinal": ordinal, "status": "waiting", "title": null,
            "startedAt": now, "completedAt": null, "updatedAt": now,
            "type": category, "requestId": request_id,
        }));
        item.extend(map(fields));
        vec![
            ProviderEvent::NodeUpdated {
                driver: DRIVER.into(),
                node: map(json!({
                    "id": node, "threadId": context.thread_id, "runId": context.run_id,
                    "parentNodeId": parent, "rootNodeId": context.root_node_id, "kind": category,
                    "status": "waiting", "countsForRun": false, "providerThreadId": context.provider_thread_id,
                    "providerTurnId": self.provider_turn_id, "nativeItemRef": native_ref(native_item),
                    "runtimeRequestId": request_id, "checkpointScopeId": null,
                    "startedAt": now, "completedAt": null,
                })),
            },
            ProviderEvent::TurnItemUpdated {
                driver: DRIVER.into(),
                turn_item: item,
                session_scoped: None,
            },
            ProviderEvent::RuntimeRequestUpdated {
                driver: DRIVER.into(),
                thread_id: Some(context.thread_id.clone()),
                runtime_request: map(request),
            },
        ]
    }

    pub(super) fn async_question(
        &mut self,
        item: &Value,
        native_id: &str,
        now: &str,
    ) -> Option<Vec<ProviderEvent>> {
        if item["type"] != "agentMessage" || item["delivery"] != "async" {
            return None;
        }
        let questions = item["questions"]
            .as_array()?
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let title = question["title"]
                    .as_str()
                    .filter(|title| !title.trim().is_empty())?;
                let options = match &question["options"] {
                    Value::Null => Vec::new(),
                    Value::Array(options) => options
                        .iter()
                        .map(|option| {
                            let label = option.as_str().filter(|label| !label.trim().is_empty())?;
                            Some(json!({ "label": label, "description": label }))
                        })
                        .collect::<Option<Vec<_>>>()?,
                    _ => return None,
                };
                Some(json!({
                    "id": format!("question-{}", index + 1), "header": "Question",
                    "question": title, "options": options,
                }))
            })
            .collect::<Option<Vec<_>>>()?;
        if questions.is_empty() {
            return None;
        }
        let item = self.item(native_id, now);
        if item.complete {
            return Some(Vec::new());
        }
        item.complete = true;
        let request_id = format!(
            "runtime-request:async:{}",
            ids::provider_item(DRIVER, native_id)
        );
        Some(self.request_events(
            json!({ "type": "message" }),
            &request_id,
            native_id,
            native_id,
            "user_input",
            json!({ "questions": questions }),
        ))
    }
}
