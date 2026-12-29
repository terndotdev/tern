//! `thread.pull-request.link`, which a Git action that opened a pull request dispatches
//! (`linkCreatedPullRequest`) and the pull request tools of agents (PR 13) dispatch with
//! `thread.pull-request.unlink`. What the command does to the thread's links is
//! `tern-server-threads-model`'s `threads::pull_requests`; the link and its orchestration event
//! are recorded here in the same transaction.

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::Value;
use tern_server_threads_model::threads::pull_requests as model;
use tern_server_vcs::pull_requests::legacy_key;

use crate::turns::intake::Limit;
use crate::unwind::unfinished;

use super::decide::load;
use super::launch::commit_internal;
use super::thread::iso;

pub use model::Link;

/// Decides and commits `link` in one transaction; the sequence it committed at.
fn commit(
    transaction: &Transaction<'_>,
    link: &Link,
    limit: Option<&Limit>,
) -> rusqlite::Result<Result<i64, String>> {
    let now = iso(Timestamp::now().as_millisecond());
    let plan = load(transaction, &link.thread_id)?
        .and_then(|thread| model::decide(link, thread, limit, legacy_key, &now));
    commit_internal(
        transaction,
        &link.command_id,
        &link.thread_id,
        link.kind,
        plan,
    )
}

impl super::Threads {
    pub async fn link_pull_request(&self, command: &Value) -> Result<i64, String> {
        self.link_pull_request_with_limit(command, None).await
    }

    pub async fn link_pull_request_with_limit(
        &self,
        command: &Value,
        limit: Option<Limit>,
    ) -> Result<i64, String> {
        let link =
            Link::read(command).ok_or_else(|| "Invalid pull request link command.".to_owned())?;
        let db = self.db().clone();
        tokio::task::spawn_blocking(move || {
            db.write(|transaction| commit(transaction, &link, limit.as_ref()))
        })
        .await
        .map_err(unfinished)?
        .map_err(|error| error.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;
    use crate::db::Database;

    const THREAD: &str = r#"{"createdBy":"user","creationSource":"web","id":"t","projectId":"p","title":"Thread","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

    fn link(command_id: &str) -> Link {
        Link::read(&json!({
            "type": "thread.pull-request.link",
            "commandId": command_id,
            "threadId": "t",
            "host": "github.com",
            "repository": "acme/demo",
            "number": 12,
            "url": "https://github.com/acme/demo/pull/12",
            "source": "created",
        }))
        .unwrap()
    }

    fn stored(db: &Database) -> (Value, i64) {
        db.read(|tx| {
            let payload: String = tx.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = 't'",
                [],
                |row| row.get(0),
            )?;
            let events: i64 = tx.query_row(
                "SELECT COUNT(*) FROM orchestration_events WHERE event_type = 'thread.pull-request-synced'",
                [],
                |row| row.get(0),
            )?;
            Ok::<_, rusqlite::Error>((serde_json::from_str(&payload).unwrap(), events))
        })
        .unwrap()
    }

    #[test]
    fn linking_an_existing_pull_request_keeps_the_link_and_records_the_event() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let thread: Map<String, Value> = serde_json::from_str(THREAD).unwrap();
        db.write(|tx| super::super::thread::write(tx, &thread))
            .unwrap();

        db.write(|tx| commit(tx, &link("c-1"), None))
            .unwrap()
            .unwrap();
        let (payload, events) = stored(&db);
        assert_eq!(payload["pullRequests"][0]["number"], 12);
        assert_eq!(payload["pullRequests"][0]["source"], "created");
        assert_eq!(payload["linkedPullRequest"], Value::Null);
        assert_ne!(payload["updatedAt"], thread["updatedAt"]);
        assert_eq!(events, 1);
        db.write(|tx| commit(tx, &link("c-2"), None))
            .unwrap()
            .unwrap();
        assert_eq!(stored(&db), (payload, 2));

        db.write(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-12-03T00:00:00.000Z', \
                 payload_json = json_set(payload_json, '$.deletedAt', '2026-12-03T00:00:00.000Z') WHERE thread_id = 't'",
                [],
            )
        }).unwrap();
        let refused = db.write(|tx| commit(tx, &link("c-3"), None)).unwrap();
        assert_eq!(refused.unwrap_err(), "Thread t is deleted.");
        assert_eq!(stored(&db).1, 2);
    }
}
