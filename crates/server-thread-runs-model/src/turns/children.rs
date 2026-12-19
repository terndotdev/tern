//! A run's provider-native subagents, ported from `RunExecutionService.ts`: which of a session's
//! events a run takes (`routeProviderEvent`), the child work it tracks while it ingests
//! (`trackChildLifecycle`), and the child work it ends with it (`cascadeTerminalizeRunOwnedSubagents`).
//!
//! A provider that runs subagents (Claude's Task tool) reports them on the parent's session: a
//! child thread (`app_thread.created`), the subagent itself (`subagent.updated`), and the child
//! thread's nodes and items, which have no run. The run that launched them takes them, and keeps
//! ingesting after its own turn ends until they settle. A run that is interrupted, fails or is
//! cancelled ends what it still holds open with its own status; a completed run leaves them
//! running in the background.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::domain::Domain;

/// `isOrchestrationV2WorkActive`.
pub fn active(status: &Value) -> bool {
    matches!(status.as_str(), Some("pending" | "running" | "waiting"))
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// `isTerminalProviderTurnStatus`.
fn terminal_turn(status: &Value) -> bool {
    matches!(
        status.as_str(),
        Some("completed" | "interrupted" | "failed" | "cancelled")
    )
}

/// `backgroundCapableTurnItemTypes`.
fn background_capable(kind: &Value) -> bool {
    matches!(
        kind.as_str(),
        Some("command_execution" | "dynamic_tool" | "subagent")
    )
}

/// The run a session's events are routed for (`ProviderEventRouteIdentity`).
pub struct Identity<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub attempt_id: &'a str,
    pub provider_thread_id: &'a str,
}

/// `ProviderEventRoutingState`, without inherited background items, which own mode does not
/// load.
#[derive(Debug, Clone)]
pub struct Routing {
    pub owned_thread_ids: HashSet<String>,
    pub root_turn_ended: bool,
    workflow_member_parents: HashMap<String, String>,
    pub owned_provider_thread_ids: HashSet<String>,
    pub owned_provider_turns: HashMap<String, String>,
    pub root_provider_turn_id: Option<String>,
}

impl Routing {
    /// `makeProviderEventRoutingState`: the run's thread and provider thread, and those of the
    /// completed native subagents it may resume (`relatedThreadIds`).
    pub fn new(
        identity: &Identity<'_>,
        provider_turn_id: Option<String>,
        related_threads: Vec<String>,
        related_provider_threads: Vec<String>,
    ) -> Self {
        let mut owned_thread_ids: HashSet<String> = related_threads.into_iter().collect();
        owned_thread_ids.insert(identity.thread_id.to_owned());
        let mut owned_provider_thread_ids: HashSet<String> =
            related_provider_threads.into_iter().collect();
        owned_provider_thread_ids.insert(identity.provider_thread_id.to_owned());
        let owned_provider_turns = provider_turn_id
            .iter()
            .map(|turn| (turn.clone(), identity.provider_thread_id.to_owned()))
            .collect();
        Self {
            owned_thread_ids,
            root_turn_ended: false,
            workflow_member_parents: HashMap::new(),
            owned_provider_thread_ids,
            owned_provider_turns,
            root_provider_turn_id: provider_turn_id,
        }
    }

    fn owns_thread(&self, thread: &Value) -> bool {
        text(thread).is_some_and(|thread| self.owned_thread_ids.contains(thread))
    }

    fn owns_child_thread(&self, identity: &Identity<'_>, thread: &Value) -> bool {
        text(thread).is_some_and(|thread| {
            thread != identity.thread_id && self.owned_thread_ids.contains(thread)
        })
    }

    /// `adoptsEarlierPlan`: only an active root turn adopts plans an earlier turn reported.
    fn adopts_earlier_plan(&self, identity: &Identity<'_>, thread: &Value) -> bool {
        text(thread) == Some(identity.thread_id) && !self.root_turn_ended
    }

    /// `routeProviderEvent`: whether the run takes the event, updating what it owns.
    pub fn route(&mut self, event: &Value, identity: &Identity<'_>) -> bool {
        let owns_run = |run: &Value| text(run) == Some(identity.run_id);
        match event["type"].as_str().unwrap_or_default() {
            "app_thread.created" => {
                let thread = &event["appThread"];
                if text(&thread["id"]) == Some(identity.thread_id) {
                    return true;
                }
                let lineage = &thread["lineage"];
                let child = text(&thread["id"]).unwrap_or_default();
                let owned_subagent = lineage["relationshipToParent"] == "subagent"
                    && self.owns_thread(&lineage["parentThreadId"])
                    && (!self.root_turn_ended
                        || self.workflow_member_parents.get(child).map(String::as_str)
                            == text(&lineage["parentThreadId"]));
                if owned_subagent {
                    self.owned_thread_ids.insert(child.to_owned());
                }
                owned_subagent
            }
            "thread_model_selection.updated" => {
                text(&event["threadId"]) == Some(identity.thread_id)
            }
            "provider_thread.updated" => {
                let thread = &event["providerThread"];
                let id = text(&thread["id"]).unwrap_or_default();
                let belongs = self.owned_provider_thread_ids.contains(id)
                    || (!thread["appThreadId"].is_null()
                        && self.owns_thread(&thread["appThreadId"]));
                if belongs {
                    self.owned_provider_thread_ids.insert(id.to_owned());
                }
                belongs
            }
            "provider_turn.updated" => {
                let turn = &event["providerTurn"];
                let id = text(&turn["id"]).unwrap_or_default();
                let provider_thread = text(&turn["providerThreadId"]).unwrap_or_default();
                let root = text(&turn["runAttemptId"]) == Some(identity.attempt_id);
                let belongs = root
                    || (provider_thread != identity.provider_thread_id
                        && self.owned_provider_thread_ids.contains(provider_thread))
                    || self.owned_provider_turns.contains_key(id)
                    || self.owns_child_thread(identity, &event["threadId"]);
                if belongs {
                    self.owned_provider_turns
                        .insert(id.to_owned(), provider_thread.to_owned());
                    if root {
                        self.root_provider_turn_id = Some(id.to_owned());
                    }
                }
                belongs
            }
            "node.updated" => {
                let node = &event["node"];
                let belongs = owns_run(&node["runId"])
                    || self.owns_child_thread(identity, &node["threadId"])
                    || (matches!(node["kind"].as_str(), Some("todo_list" | "plan"))
                        && self.adopts_earlier_plan(identity, &node["threadId"]));
                if belongs && let Some(provider_thread) = text(&node["providerThreadId"]) {
                    self.owned_provider_thread_ids
                        .insert(provider_thread.to_owned());
                }
                belongs
            }
            "subagent.updated" => {
                let subagent = &event["subagent"];
                let child = &subagent["childThreadId"];
                if subagent["origin"] == "provider_native"
                    && text(&subagent["threadId"]) == Some(identity.thread_id)
                    && !subagent["runId"].is_null()
                    && !owns_run(&subagent["runId"])
                    && self.owns_child_thread(identity, child)
                {
                    // Another run took the child over.
                    self.owned_thread_ids
                        .remove(text(child).unwrap_or_default());
                    if let Some(provider_thread) = text(&subagent["providerThreadId"]) {
                        self.owned_provider_thread_ids.remove(provider_thread);
                        self.owned_provider_turns
                            .retain(|_, thread| thread != provider_thread);
                    }
                    return false;
                }
                let belongs = owns_run(&subagent["runId"])
                    || self.owns_child_thread(identity, &subagent["threadId"]);
                // Resumes give child threads to the live run, which may not have seen them made.
                if owns_run(&subagent["runId"])
                    && !self.root_turn_ended
                    && active(&subagent["status"])
                    && subagent["origin"] == "provider_native"
                    && !child.is_null()
                    && !self.owns_thread(child)
                {
                    self.owned_thread_ids
                        .insert(text(child).unwrap_or_default().to_owned());
                }
                let Some(agents) = subagent["workflow"]["agents"].as_array() else {
                    return belongs;
                };
                if !owns_run(&subagent["runId"]) || child.is_null() {
                    return belongs;
                }
                for member in agents {
                    if let Some(member_thread) = text(&member["childThreadId"]) {
                        self.workflow_member_parents.insert(
                            member_thread.to_owned(),
                            text(child).unwrap_or_default().to_owned(),
                        );
                    }
                }
                true
            }
            "message.updated" => {
                let message = &event["message"];
                owns_run(&message["runId"])
                    || self.owns_child_thread(identity, &message["threadId"])
            }
            "steer.updated" => owns_run(&event["runId"]),
            "turn_item.updated" => {
                let item = &event["turnItem"];
                owns_run(&item["runId"])
                    || self.owns_child_thread(identity, &item["threadId"])
                    || (matches!(item["type"].as_str(), Some("todo_list" | "proposed_plan"))
                        && self.adopts_earlier_plan(identity, &item["threadId"]))
            }
            "plan.updated" => {
                let plan = &event["plan"];
                owns_run(&plan["runId"])
                    || self.owns_child_thread(identity, &plan["threadId"])
                    || self.adopts_earlier_plan(identity, &plan["threadId"])
            }
            "runtime_request.updated" => {
                self.owns_child_thread(identity, &event["threadId"])
                    || text(&event["runtimeRequest"]["providerTurnId"])
                        .is_some_and(|turn| self.owned_provider_turns.contains_key(turn))
            }
            "background_work.updated" => text(&event["providerTurnId"])
                .is_some_and(|turn| self.owned_provider_turns.contains_key(turn)),
            "turn.terminal" => {
                let root = text(&event["providerTurnId"]).is_some()
                    && text(&event["providerTurnId"]) == self.root_provider_turn_id.as_deref();
                if root {
                    self.root_turn_ended = true;
                }
                root
            }
            // The session pump handles the rest itself; runs never see them.
            _ => false,
        }
    }
}

/// `OpenRunOwnedSubagentProjection`: the run's child work still open, as the provider last
/// reported it. Maps keep the order entries first appeared in, as upstream's do.
#[derive(Debug, Default, Clone)]
pub struct Open {
    pub subagents: Map<String, Value>,
    /// The run's subagent items, by subagent id.
    pub turn_items: Map<String, Value>,
    pub child_turn_items: Map<String, Value>,
    pub nodes: Map<String, Value>,
    pub linked_child_thread_ids: Vec<String>,
}

impl Open {
    pub fn is_empty(&self) -> bool {
        self.subagents.is_empty()
            && self.turn_items.is_empty()
            && self.child_turn_items.is_empty()
            && self.nodes.is_empty()
    }

    fn link(&mut self, child: &Value) {
        if let Some(child) = text(child)
            && !self.linked_child_thread_ids.iter().any(|id| id == child)
        {
            self.linked_child_thread_ids.push(child.to_owned());
        }
    }
}

/// Sets `key` in an ordered map while its work is open, or removes it once it settled.
fn track(map: &mut Map<String, Value>, key: &str, value: &Value, open: bool) {
    if open {
        map.insert(key.to_owned(), value.clone());
    } else {
        map.shift_remove(key);
    }
}

/// What a run tracks of the work its turn started.
#[derive(Debug, Default)]
pub struct Children {
    pub open: Open,
    /// `activeChildProviderTurns`.
    pub child_provider_turns: HashSet<String>,
    /// `activeChildSubagents`: subagent id to its thread.
    pub child_subagents: HashMap<String, String>,
    /// `activeBackgroundTurnItems`.
    pub background_items: HashSet<String>,
    /// `openRootToolCalls`: tool calls on the root thread only a live process can end.
    pub open_root_tool_calls: Vec<String>,
    /// `pendingBackgroundProviderTurns`.
    pub pending_background_turns: HashSet<String>,
    /// `childSnapshotPendingWork`: owned child provider threads whose last snapshot reported
    /// pending work.
    pub child_snapshot_pending_work: HashSet<String>,
}

impl Children {
    /// `trackChildLifecycle`: what one routed event changes. `delivered` is whether the
    /// streaming filter let it through.
    pub fn track(
        &mut self,
        event: &Value,
        delivered: bool,
        identity: &Identity<'_>,
        routing: &Routing,
    ) {
        let run = identity.run_id;
        let thread = identity.thread_id;
        let owned_child = |id: &Value| {
            text(id).is_some_and(|id| id != thread && routing.owned_thread_ids.contains(id))
        };
        match event["type"].as_str().unwrap_or_default() {
            "provider_turn.updated" => {
                let turn = &event["providerTurn"];
                let root = text(&turn["runAttemptId"]) == Some(identity.attempt_id)
                    || (text(&turn["id"]).is_some()
                        && text(&turn["id"]) == routing.root_provider_turn_id.as_deref());
                if !root {
                    let id = text(&turn["id"]).unwrap_or_default().to_owned();
                    if terminal_turn(&turn["status"]) {
                        self.child_provider_turns.remove(&id);
                    } else {
                        self.child_provider_turns.insert(id);
                    }
                }
            }
            "subagent.updated" => {
                let subagent = &event["subagent"];
                let id = text(&subagent["id"]).unwrap_or_default();
                let root_run = text(&subagent["runId"]) == Some(run);
                let child_thread = owned_child(&subagent["threadId"]);
                if root_run || child_thread {
                    if active(&subagent["status"]) {
                        self.child_subagents.insert(
                            id.to_owned(),
                            text(&subagent["threadId"]).unwrap_or_default().to_owned(),
                        );
                    } else {
                        self.child_subagents.remove(id);
                    }
                }
                // Nested native subagents are recorded on the child thread with no run; they end
                // with this run too.
                if root_run
                    || (child_thread
                        && subagent["runId"].is_null()
                        && subagent["origin"] == "provider_native")
                {
                    self.open.link(&subagent["childThreadId"]);
                    track(
                        &mut self.open.subagents,
                        id,
                        subagent,
                        active(&subagent["status"]),
                    );
                }
            }
            "node.updated" => {
                let node = &event["node"];
                let root_subagent = node["kind"] == "subagent" && text(&node["runId"]) == Some(run);
                let child_thread = owned_child(&node["threadId"])
                    && (node["runId"].is_null() || text(&node["runId"]) == Some(run));
                if root_subagent || child_thread {
                    track(
                        &mut self.open.nodes,
                        text(&node["id"]).unwrap_or_default(),
                        node,
                        active(&node["status"]),
                    );
                }
            }
            "turn_item.updated" => {
                let item = &event["turnItem"];
                let id = text(&item["id"]).unwrap_or_default();
                let root_run = text(&item["runId"]) == Some(run);
                let child_thread = owned_child(&item["threadId"]);
                if background_capable(&item["type"]) && (root_run || child_thread) {
                    if active(&item["status"]) {
                        self.background_items.insert(id.to_owned());
                    } else {
                        self.background_items.remove(id);
                    }
                    if text(&item["threadId"]) == Some(thread)
                        && matches!(
                            item["type"].as_str(),
                            Some("command_execution" | "dynamic_tool")
                        )
                    {
                        self.open_root_tool_calls.retain(|open| open != id);
                        if active(&item["status"]) {
                            self.open_root_tool_calls.push(id.to_owned());
                        }
                    }
                }
                if child_thread && (item["runId"].is_null() || root_run) && delivered {
                    track(
                        &mut self.open.child_turn_items,
                        id,
                        item,
                        active(&item["status"]),
                    );
                }
                if root_run && item["type"] == "subagent" {
                    self.open.link(&item["childThreadId"]);
                    track(
                        &mut self.open.turn_items,
                        text(&item["subagentId"]).unwrap_or_default(),
                        item,
                        active(&item["status"]),
                    );
                }
            }
            "provider_thread.updated" => {
                let id = text(&event["providerThread"]["id"]).unwrap_or_default();
                if id != identity.provider_thread_id {
                    match event["pendingBackgroundWork"].as_bool() {
                        Some(true) => {
                            self.child_snapshot_pending_work.insert(id.to_owned());
                        }
                        Some(false) => {
                            self.child_snapshot_pending_work.remove(id);
                        }
                        None => {}
                    }
                }
            }
            "background_work.updated" => {
                let turn = text(&event["providerTurnId"])
                    .unwrap_or_default()
                    .to_owned();
                if event["pending"] == true {
                    self.pending_background_turns.insert(turn);
                } else {
                    self.pending_background_turns.remove(&turn);
                }
            }
            _ => {}
        }
    }

    /// What `routeEvent` drops when another run took a child over: the child's work stops
    /// counting here.
    pub fn detach(&mut self, moved: &Value, routing: &Routing) {
        let child = text(&moved["childThreadId"]).unwrap_or_default();
        let moved_id = text(&moved["id"]).unwrap_or_default();
        let mut subagent_ids: HashSet<String> = HashSet::from([moved_id.to_owned()]);
        for subagent in self.open.subagents.values() {
            if text(&subagent["threadId"]) == Some(child) {
                subagent_ids.insert(text(&subagent["id"]).unwrap_or_default().to_owned());
            }
        }
        let detached_items: HashSet<String> = self
            .open
            .child_turn_items
            .values()
            .chain(self.open.turn_items.values())
            .filter(|item| {
                text(&item["threadId"]) == Some(child) || text(&item["nodeId"]) == Some(moved_id)
            })
            .filter_map(|item| text(&item["id"]).map(str::to_owned))
            .collect();
        self.open
            .subagents
            .retain(|id, _| !subagent_ids.contains(id));
        self.open.turn_items.shift_remove(moved_id);
        self.open
            .child_turn_items
            .retain(|_, item| text(&item["threadId"]) != Some(child));
        self.open
            .nodes
            .retain(|id, node| id != moved_id && text(&node["threadId"]) != Some(child));
        self.open.linked_child_thread_ids.retain(|id| id != child);
        self.child_subagents
            .retain(|id, thread| !subagent_ids.contains(id) && thread != child);
        self.child_provider_turns
            .retain(|turn| routing.owned_provider_turns.contains_key(turn));
        self.pending_background_turns
            .retain(|turn| routing.owned_provider_turns.contains_key(turn));
        self.child_snapshot_pending_work
            .retain(|thread| routing.owned_provider_thread_ids.contains(thread));
        self.background_items
            .retain(|item| !detached_items.contains(item));
    }

    /// `agentTurnsSettled`, once the root turn ended: whether the turns the run drives settled.
    pub fn agent_turns_settled(&self, terminal: &Value) -> bool {
        if terminal["status"] != "completed" && !children_continue(terminal) {
            return true;
        }
        self.pending_background_turns.is_empty()
            && self.child_provider_turns.is_empty()
            && self.child_subagents.is_empty()
    }

    /// The open work that holds the stream past the root turn: background items and child
    /// provider threads with pending work.
    pub fn holds_stream(&self) -> bool {
        !self.background_items.is_empty() || !self.child_snapshot_pending_work.is_empty()
    }
}

/// `childTurnsContinue`: a failed turn whose child turns go on.
pub fn children_continue(terminal: &Value) -> bool {
    terminal["status"] == "failed" && terminal["childTurnsContinue"] == true
}

/// `isRunOwnedSubagentTerminalStatus`.
pub fn ends_children(status: &str) -> bool {
    matches!(status, "interrupted" | "failed" | "cancelled")
}

/// The run a cascade ends work for.
pub struct Owner<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub provider_instance_id: &'a str,
}

fn settle(payload: &Value, changes: &[(&str, Value)]) -> Map<String, Value> {
    let mut payload = payload.as_object().cloned().unwrap_or_default();
    for (key, value) in changes {
        payload.insert((*key).to_owned(), value.clone());
    }
    payload
}

/// `cascadeTerminalizeRunOwnedSubagents`: the run's open subagents, their nodes and items, and
/// the open items of their child threads, ended with `status`.
pub fn cascade(owner: &Owner<'_>, open: &Open, status: &str, at: &str) -> Vec<Domain> {
    let mut events = Vec::new();
    // Linkage outlives the rows: a child node can settle after its subagent did.
    let mut children: HashSet<&str> = open
        .linked_child_thread_ids
        .iter()
        .map(String::as_str)
        .collect();
    for item in open.subagents.values().chain(open.turn_items.values()) {
        if let Some(child) = text(&item["childThreadId"]) {
            children.insert(child);
        }
    }
    let mut keys: Vec<&String> = Vec::new();
    for key in open
        .subagents
        .keys()
        .chain(open.turn_items.keys())
        .chain(open.nodes.keys())
    {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let ended = |payload: &Value, streaming: bool| {
        let mut changes = Vec::new();
        if streaming && payload.get("streaming").is_some() {
            changes.push(("streaming", json!(false)));
        }
        changes.extend([
            ("status", json!(status)),
            ("completedAt", json!(at)),
            ("updatedAt", json!(at)),
        ]);
        settle(payload, &changes)
    };
    let domain = |kind: &'static str,
                  thread_id: &Value,
                  run_id: String,
                  node_id: Option<&str>,
                  driver: Option<&str>,
                  provider_instance_id: &str,
                  payload: Map<String, Value>| Domain {
        kind,
        thread_id: text(thread_id).unwrap_or_default().to_owned(),
        run_id: Some(run_id),
        node_id: node_id.map(str::to_owned),
        driver: driver.map(str::to_owned),
        provider_instance_id: Some(provider_instance_id.to_owned()),
        occurred_at: at.to_owned(),
        payload,
    };
    for key in keys {
        if let Some(subagent) = open.subagents.get(key)
            && active(&subagent["status"])
        {
            events.push(domain(
                "subagent.updated",
                &subagent["threadId"],
                owner.run_id.to_owned(),
                text(&subagent["id"]),
                text(&subagent["driver"]),
                text(&subagent["providerInstanceId"]).unwrap_or_default(),
                ended(subagent, false),
            ));
        }
        if let Some(node) = open.nodes.get(key) {
            let mine = text(&node["threadId"]) == Some(owner.thread_id)
                && text(&node["runId"]) == Some(owner.run_id);
            let linked = text(&node["threadId"]).is_some_and(|thread| children.contains(thread));
            if (mine || linked) && active(&node["status"]) {
                events.push(domain(
                    "node.updated",
                    &node["threadId"],
                    text(&node["runId"]).unwrap_or(owner.run_id).to_owned(),
                    text(&node["id"]),
                    None,
                    owner.provider_instance_id,
                    settle(
                        node,
                        &[("status", json!(status)), ("completedAt", json!(at))],
                    ),
                ));
            }
        }
        if let Some(item) = open.turn_items.get(key)
            && text(&item["runId"]) == Some(owner.run_id)
            && active(&item["status"])
        {
            events.push(domain(
                "turn-item.updated",
                &item["threadId"],
                owner.run_id.to_owned(),
                text(&item["nodeId"]),
                None,
                owner.provider_instance_id,
                ended(item, false),
            ));
        }
    }
    for item in open.child_turn_items.values() {
        let child = text(&item["threadId"]).is_some_and(|thread| children.contains(thread));
        if !child || !active(&item["status"]) {
            continue;
        }
        events.push(domain(
            "turn-item.updated",
            &item["threadId"],
            text(&item["runId"]).unwrap_or(owner.run_id).to_owned(),
            text(&item["nodeId"]),
            None,
            owner.provider_instance_id,
            ended(item, true),
        ));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: Identity<'static> = Identity {
        thread_id: "parent",
        run_id: "run-1",
        attempt_id: "attempt-1",
        provider_thread_id: "pt-1",
    };

    fn routing() -> Routing {
        Routing::new(&IDENTITY, Some("turn-1".into()), Vec::new(), Vec::new())
    }

    fn child_created(child: &str, parent: &str) -> Value {
        json!({ "type": "app_thread.created", "appThread": {
            "id": child,
            "lineage": { "parentThreadId": parent, "relationshipToParent": "subagent" },
        } })
    }

    fn subagent(id: &str, child: &str, status: &str, run: Value) -> Value {
        json!({ "type": "subagent.updated", "subagent": {
            "id": id, "threadId": "parent", "runId": run, "origin": "provider_native",
            "driver": "claudeAgent", "providerInstanceId": "claudeAgent",
            "providerThreadId": null, "childThreadId": child, "status": status,
            "completedAt": null, "updatedAt": "2026-12-04T00:00:00.000Z",
        } })
    }

    #[test]
    fn a_run_takes_its_subagents_child_threads_until_its_turn_ends() {
        let mut routing = routing();
        assert!(routing.route(&child_created("child", "parent"), &IDENTITY));
        let item = json!({ "type": "turn_item.updated", "turnItem": {
            "id": "i", "threadId": "child", "runId": null, "type": "assistant_message",
        } });
        assert!(routing.route(&item, &IDENTITY));
        // Another thread's subagent is not this run's.
        assert!(!routing.route(&child_created("other", "elsewhere"), &IDENTITY));
        let terminal = json!({ "type": "turn.terminal", "providerTurnId": "turn-1" });
        assert!(routing.route(&terminal, &IDENTITY));
        assert!(routing.root_turn_ended);
        // A child made after the root turn ended belongs to the run that is live then.
        assert!(!routing.route(&child_created("late", "parent"), &IDENTITY));
        // The child it already took still reports to it.
        assert!(routing.route(&item, &IDENTITY));
    }

    #[test]
    fn a_later_run_takes_a_child_over() {
        let mut routing = routing();
        routing.route(&child_created("child", "parent"), &IDENTITY);
        let moved = subagent("s", "child", "running", json!("run-2"));
        assert!(!routing.route(&moved, &IDENTITY));
        assert!(!routing.owned_thread_ids.contains("child"));
    }

    #[test]
    fn a_completed_run_holds_its_stream_while_a_subagent_runs() {
        let routing = routing();
        let mut children = Children::default();
        let running = subagent("s", "child", "running", json!("run-1"));
        children.track(&running, true, &IDENTITY, &routing);
        let completed = json!({ "status": "completed" });
        assert!(!children.agent_turns_settled(&completed));
        // An interrupted turn ends its children, so nothing holds it.
        assert!(children.agent_turns_settled(&json!({ "status": "interrupted" })));
        let done = subagent("s", "child", "completed", json!("run-1"));
        children.track(&done, true, &IDENTITY, &routing);
        assert!(children.agent_turns_settled(&completed));
    }

    #[test]
    fn an_interrupted_run_ends_its_open_child_work() {
        let mut routing = routing();
        routing.route(&child_created("child", "parent"), &IDENTITY);
        let mut children = Children::default();
        children.track(
            &subagent("s", "child", "running", json!("run-1")),
            true,
            &IDENTITY,
            &routing,
        );
        let child_item = json!({ "type": "turn_item.updated", "turnItem": {
            "id": "i", "threadId": "child", "runId": null, "nodeId": "root",
            "type": "assistant_message", "status": "running", "streaming": true,
        } });
        children.track(&child_item, true, &IDENTITY, &routing);
        let settled_item = json!({ "type": "turn_item.updated", "turnItem": {
            "id": "j", "threadId": "child", "runId": null, "nodeId": "root",
            "type": "reasoning", "status": "completed",
        } });
        children.track(&settled_item, true, &IDENTITY, &routing);
        let owner = Owner {
            thread_id: "parent",
            run_id: "run-1",
            provider_instance_id: "claudeAgent",
        };
        let events = cascade(
            &owner,
            &children.open,
            "interrupted",
            "2026-12-04T00:00:01.000Z",
        );
        let kinds: Vec<(&str, &str)> = events
            .iter()
            .map(|event| (event.kind, event.payload["id"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kinds,
            [("subagent.updated", "s"), ("turn-item.updated", "i")]
        );
        assert_eq!(events[0].payload["status"], "interrupted");
        assert_eq!(events[1].payload["streaming"], false);
        assert_eq!(events[1].run_id.as_deref(), Some("run-1"));
    }
}
