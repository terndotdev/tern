//! `thread.pull-request.link`, which a Git action that opened a pull request dispatches
//! (`linkCreatedPullRequest`) and the pull request tools of agents (PR 13) dispatch with
//! `thread.pull-request.unlink`, ported from the case of `Orchestrator.ts`'s thread decider.
//! The link and its orchestration event are recorded in the same transaction.

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::{Map, Value, json};
use tern_server_vcs::pull_requests::{Key, legacy_key, visible};

use crate::turns::intake::Limit;

use super::decide::{Plan, Refusal, load, thread_event};
use super::launch::commit_internal;
use super::thread::iso;

/// The link or unlink command's fields, as `OrchestrationV2ServerCommand` decodes them.
pub struct Link {
    /// `thread.pull-request.link` or `thread.pull-request.unlink`.
    pub kind: &'static str,
    pub command_id: String,
    pub thread_id: String,
    /// The key, URL, source and optional repository web URL.
    pub fields: Map<String, Value>,
}

impl Link {
    /// A link or unlink command; `None` for any other.
    pub fn read(command: &Value) -> Option<Self> {
        let object = command.as_object()?;
        let kind = match object.get("type")?.as_str()? {
            "thread.pull-request.link" => "thread.pull-request.link",
            "thread.pull-request.unlink" => "thread.pull-request.unlink",
            _ => return None,
        };
        let text = |key: &str| {
            let value = tern_server_wire::schema::js_trim(object.get(key)?.as_str()?);
            (!value.is_empty()).then(|| value.to_owned())
        };
        let mut fields = Map::new();
        for key in ["host", "repository", "url", "source", "repositoryWebUrl"] {
            if let Some(value) = text(key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        let number = object
            .get("number")?
            .as_u64()
            .filter(|number| (1..=9_007_199_254_740_991).contains(number))?;
        fields.insert("number".to_owned(), json!(number));
        let required: &[&str] = if kind == "thread.pull-request.link" {
            if !matches!(
                fields.get("source").and_then(Value::as_str),
                Some("manual" | "created" | "agent" | "stack" | "stack-dismissed")
            ) {
                return None;
            }
            &["host", "repository", "url"]
        } else {
            &["host", "repository"]
        };
        required
            .iter()
            .all(|key| fields.contains_key(*key))
            .then_some(Self {
                kind,
                command_id: text("commandId")?,
                thread_id: text("threadId")?,
                fields,
            })
    }
}

fn fresh(key: &Key, url: &Value, source: &str, now: &str) -> Value {
    json!({"host": key.host, "repository": key.repository, "number": key.number,
        "url": url, "source": source, "linkedAt": now, "snapshot": null, "stack": null})
}

fn link_decision(
    link: &Link,
    now: &str,
    legacy: &Value,
    branch: &Value,
    mut links: Vec<Value>,
) -> Option<(Vec<Value>, Value)> {
    let fields = Value::Object(link.fields.clone());
    let key = Key::of(&fields)?;
    let mut existing = links
        .iter()
        .position(|row| Key::of(row).as_ref() == Some(&key));
    if link.kind == "thread.pull-request.link" {
        let source = fields["source"].as_str()?;
        if existing.is_some_and(|index| {
            links[index]["source"] != "stack-dismissed"
                || matches!(source, "stack" | "stack-dismissed")
        }) {
            return None;
        }
        let branch_key = legacy_key(branch);
        let keep_branch = source == "manual"
            || source == "created"
                && branch_key.as_ref().is_some_and(|branch| {
                    branch.host != key.host || branch.repository != key.repository
                });
        if keep_branch
            && !links.iter().any(visible)
            && let Some(branch_key) = branch_key
            && branch_key != key
            && !links
                .iter()
                .any(|row| Key::of(row).as_ref() == Some(&branch_key))
        {
            links.insert(0, fresh(&branch_key, &branch["url"], "manual", now));
            existing = existing.map(|index| index + 1);
        }
        let mut entry = existing.map_or_else(
            || fresh(&key, &fields["url"], source, now),
            |index| links.remove(index),
        );
        entry["source"] = fields["source"].clone();
        entry["url"] = fields["url"].clone();
        if let Some(web_url) = fields.get("repositoryWebUrl") {
            entry["repositoryWebUrl"] = web_url.clone();
        }
        links.push(entry);
    } else {
        let index = existing?;
        let belongs_to_stack = links[index]["source"] == "stack"
            || !links[index]["stack"].is_null()
            || links.iter().any(|row| {
                Key::of(row)
                    .is_some_and(|row| row.host == key.host && row.repository == key.repository)
                    && row["stack"]["layers"].as_array().is_some_and(|layers| {
                        layers
                            .iter()
                            .any(|layer| layer["number"].as_u64() == Some(key.number))
                    })
            });
        if belongs_to_stack {
            let entry = links[index].as_object_mut()?;
            entry.insert("source".into(), json!("stack-dismissed"));
            if let Some(watch) = entry.remove("watch").filter(|watch| !watch.is_null()) {
                entry.insert("endedWatch".into(), watch);
            }
        } else {
            links.remove(index);
        }
    }
    let kept = legacy_key(legacy).is_some_and(|key| {
        links
            .iter()
            .any(|row| visible(row) && Key::of(row).as_ref() == Some(&key))
    });
    Some((links, if kept { legacy.clone() } else { Value::Null }))
}

fn decide(
    transaction: &Transaction<'_>,
    link: &Link,
    now: i64,
    limit: Option<&Limit>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut updated = match load(transaction, &link.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if updated.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {} is deleted.",
            link.thread_id
        ))));
    }
    if let Some(limit) = limit
        && let Some(refusal) = limit.refusal(
            &link.thread_id,
            updated.text("runtimeMode").unwrap_or("full-access"),
            updated.text("interactionMode").unwrap_or("default"),
        )
    {
        return Ok(Err(refusal));
    }
    let legacy = updated.get("linkedPullRequest").unwrap_or(&Value::Null);
    let branch = updated.get("branchPullRequest").unwrap_or(&Value::Null);
    let links = match updated.get("pullRequests") {
        Some(Value::Array(links)) => links.clone(),
        None => legacy_key(legacy)
            .map(|key| fresh(&key, &legacy["url"], "manual", "1970-01-01T00:00:00.000Z"))
            .into_iter()
            .collect(),
        Some(_) => {
            return Ok(Err(Refusal::Dispatch(
                "The stored pull request links are invalid.".into(),
            )));
        }
    };
    let now = iso(now);
    if let Some((links, legacy)) = link_decision(link, &now, legacy, branch, links) {
        updated.set("pullRequests", Value::Array(links));
        updated.set("linkedPullRequest", legacy);
        updated.set("updatedAt", json!(now));
    }
    Ok(
        thread_event("thread.pull-request-synced", &updated, &now).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// Decides and commits `link` in one transaction; the sequence it committed at.
fn commit(
    transaction: &Transaction<'_>,
    link: &Link,
    limit: Option<&Limit>,
) -> rusqlite::Result<Result<i64, String>> {
    let plan = decide(transaction, link, Timestamp::now().as_millisecond(), limit)?;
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
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn unlinking_a_stack_layer_preserves_its_ended_watch_and_allows_manual_relinking() {
        let command = link("created");
        let now = "2026-12-03T00:00:00.000Z";
        let mut stack_layer = fresh(
            &Key::of(&Value::Object(command.fields.clone())).unwrap(),
            &command.fields["url"],
            "stack",
            now,
        );
        stack_layer["watch"] = json!({"status": "watching"});
        let mut unlink = link("unlink");
        unlink.kind = "thread.pull-request.unlink";
        let (dismissed, _) =
            link_decision(&unlink, now, &Value::Null, &Value::Null, vec![stack_layer]).unwrap();
        assert_eq!(dismissed[0]["source"], "stack-dismissed");
        assert_eq!(dismissed[0]["endedWatch"]["status"], "watching");
        assert!(dismissed[0].get("watch").is_none());
        let (relinked, _) =
            link_decision(&command, now, &Value::Null, &Value::Null, dismissed).unwrap();
        assert_eq!(relinked[0]["source"], "created");
        assert_eq!(relinked[0]["endedWatch"]["status"], "watching");
    }
}
