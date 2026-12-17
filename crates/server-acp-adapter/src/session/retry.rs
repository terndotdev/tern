//! A failure the turn goes on after (`reportProviderRetry`, `emitProviderRetry`): its `error`
//! item shows the provider retrying, then recovered, stopped or failed with the turn.

use serde_json::{Value, json};
use tern_server_provider::failure::{ProviderFailureItemContext, make_provider_retry_turn_item};

use super::state::{ActiveTurn, ProviderRetry, State};
use super::{Session, now};

impl Session {
    /// `reportProviderRetry`: the turn of `session_id` goes on after `failure`.
    pub(crate) fn report_provider_retry(
        &self,
        state: &mut State,
        session_id: &str,
        failure: Value,
    ) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if turn.finalized || turn.interrupted || turn.native_thread_id != session_id {
            return;
        }
        let previous = turn.provider_retry.take();
        let attempt = previous
            .as_ref()
            .and_then(|retry| retry.retry["attempt"].as_u64())
            .unwrap_or(0)
            + 1;
        let item_ordinal = match &previous {
            Some(previous) => previous.item_ordinal,
            None => turn.item_ordinal(&format!("terminal-failure:{}", turn.provider_turn_id)),
        };
        turn.provider_retry = Some(ProviderRetry {
            failure,
            retry: json!({ "attempt": attempt, "maxAttempts": null, "retryDelayMs": null }),
            started_at: previous.map_or_else(now, |previous| previous.started_at),
            item_ordinal,
        });
        self.emit_provider_retry(state, "running");
    }

    /// `emitProviderRetry`: the retry's item at `status`; one that is no longer running is done.
    pub(crate) fn emit_provider_retry(&self, state: &mut State, status: &str) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let Some(retry) = turn.provider_retry.clone() else {
            return;
        };
        self.emit_turn_item(&retry_item(self.driver, turn, &retry, status));
        if status != "running" {
            turn.provider_retry = None;
        }
    }
}

fn retry_item(
    driver: &str,
    turn: &ActiveTurn,
    retry: &ProviderRetry,
    status: &str,
) -> serde_json::Map<String, Value> {
    let run_id = turn.run_id().as_str();
    let node_id = Some(turn.root_node_id());
    let context = ProviderFailureItemContext {
        id: None,
        driver,
        thread_id: turn.thread_id(),
        run_id,
        node_id,
        provider_thread_id: turn.provider_thread_id(),
        provider_turn_id: &turn.provider_turn_id,
        item_ordinal: retry.item_ordinal,
        failure: &retry.failure,
    };
    match make_provider_retry_turn_item(&context, &retry.retry, status, &retry.started_at, &now()) {
        Value::Object(item) => item,
        _ => serde_json::Map::new(),
    }
}
