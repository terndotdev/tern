//! A turn's errors: Codex's `error` notifications, the row of a request Codex retries, and the
//! failure the turn ends with.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_provider::failure::{ProviderFailureItemContext, make_provider_retry_turn_item};
use tern_server_provider::{ProviderEvent, ids};

use super::{DRIVER, Turn, map};
use crate::failure::{Reported, turn_failure};

/// A request Codex is retrying.
#[derive(Debug, Clone)]
pub(super) struct Retry {
    reported: Reported,
    /// `OrchestrationV2ProviderRetry`.
    progress: Value,
    started_at: String,
}

/// What a failed turn's terminal carries, and nothing for a turn that did not fail.
#[derive(Default)]
pub(super) struct Failed {
    pub failure: Option<Map<String, Value>>,
    pub item_ordinal: Option<u64>,
    pub item_id: Option<String>,
    pub retry: Option<Map<String, Value>>,
    pub retry_started_at: Option<String>,
}

/// `parseCodexRetryProgress`: "Reconnecting... 2/5".
fn retry_progress(message: &str) -> Option<(u64, u64)> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed short regex uses supported syntax"
    )]
    static PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u:\b)([0-9]+)\s*/\s*([0-9]+)(?-u:\b)").expect("the pattern compiles")
    });
    let found = PROGRESS.captures(message)?;
    let (attempt, most) = (found[1].parse().ok()?, found[2].parse().ok()?);
    (attempt >= 1 && most >= 1).then_some((attempt, most))
}

impl Turn {
    /// Codex's `error` notification: the error the turn is about to end with, or one it retries,
    /// which shows as a row until the model answers again or the turn ends.
    pub(super) fn error_notice(&mut self, params: &Value, now: &str) -> Vec<ProviderEvent> {
        let error = &params["error"];
        if !error.is_object() {
            return Vec::new();
        }
        if params["willRetry"] != true {
            self.noticed = Some(Reported::notice(error, false));
            return Vec::new();
        }
        let previous = self.retry.take();
        let progress = error["message"].as_str().and_then(retry_progress);
        let attempt = progress.map_or_else(
            || {
                previous
                    .as_ref()
                    .and_then(|retry| retry.progress["attempt"].as_u64())
                    .unwrap_or(0)
                    + 1
            },
            |(attempt, _)| attempt,
        );
        let retry = Retry {
            reported: Reported::notice(error, true),
            // Codex drops the count once it waits for the network, which has no limit.
            progress: json!({
                "attempt": attempt, "maxAttempts": progress.map(|(_, most)| most),
                "retryDelayMs": null,
            }),
            started_at: previous.map_or_else(|| now.to_owned(), |retry| retry.started_at),
        };
        let row = self.retry_row(&retry, "running", now);
        self.retry = Some(retry);
        vec![row]
    }

    /// The model answered again, so the request Codex retried recovered.
    pub(super) fn retry_recovered(&mut self, now: &str) -> Option<ProviderEvent> {
        let retry = self.retry.take()?;
        let row = self.retry_row(&retry, "completed", now);
        self.recovered_retries += 1;
        Some(row)
    }

    /// The row of a request Codex was still retrying when the turn ended without failing, or its
    /// process did.
    pub(crate) fn retry_stopped(&mut self, status: &str, now: &str) -> Option<ProviderEvent> {
        let retry = self.retry.take()?;
        Some(self.retry_row(&retry, status, now))
    }

    /// The failure of a turn that ended with `error`, which takes over the retry's row.
    pub(super) fn failed(&mut self, error: &Value, now: &str) -> Failed {
        let retry = self.retry.take();
        let failure = turn_failure(
            error,
            self.noticed.as_ref(),
            retry.as_ref().map(|retry| &retry.reported),
        );
        let (item_ordinal, item_id) = self.failure_row(now);
        Failed {
            failure: Some(map(failure)),
            item_ordinal: Some(item_ordinal),
            item_id,
            retry_started_at: retry.as_ref().map(|retry| retry.started_at.clone()),
            retry: retry.map(|retry| map(retry.progress)),
        }
    }

    /// The ordinal and id of the turn's failure row. Each retry after a recovery gets its own,
    /// placed after the turn's progress so far; `None` is the turn's single row.
    fn failure_row(&mut self, now: &str) -> (u64, Option<String>) {
        let mut key = format!("terminal-failure:{}", self.provider_turn_id);
        if self.recovered_retries > 0 {
            key = format!("{key}:{}", self.recovered_retries);
        }
        let id = (self.recovered_retries > 0).then(|| ids::provider_item(DRIVER, &key));
        (self.item(&key, now).ordinal, id)
    }

    fn retry_row(&mut self, retry: &Retry, status: &str, now: &str) -> ProviderEvent {
        let (ordinal, id) = self.failure_row(now);
        let context = ProviderFailureItemContext {
            id: id.as_deref(),
            driver: DRIVER,
            thread_id: &self.context.thread_id,
            run_id: Some(&self.context.run_id),
            node_id: Some(&self.context.root_node_id),
            provider_thread_id: &self.context.provider_thread_id,
            provider_turn_id: &self.provider_turn_id,
            item_ordinal: i64::try_from(ordinal).unwrap_or(i64::MAX),
            failure: &retry.reported.failure,
        };
        let row = make_provider_retry_turn_item(
            &context,
            &retry.progress,
            status,
            &retry.started_at,
            now,
        );
        ProviderEvent::TurnItemUpdated {
            driver: DRIVER.to_owned(),
            turn_item: map(row),
            session_scoped: None,
        }
    }
}
