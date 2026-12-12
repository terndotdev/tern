//! Stops a single Claude task through the session that owns it.

use std::time::Duration;

use tern_server_provider::Operation;

use super::*;
use crate::turns::subagents;

const STOP_TIMEOUT: Duration = Duration::from_secs(2);

impl Threads {
    pub(super) async fn stop_subagent(
        self: &Arc<Self>,
        command: &Command,
        run_id: &str,
        subagent_id: &str,
        limit: Option<&intake::Limit>,
    ) -> Answer {
        let outcome = self
            .stop_subagent_inner(command, run_id, subagent_id, limit)
            .await;
        Answer::Exit(match outcome {
            Ok(Outcome::Accepted(sequence)) => Ok(json!({ "sequence": sequence })),
            Ok(Outcome::Failed(cause)) => Err(dispatch_error(
                &command.command_id,
                command.kind_name(),
                &cause.to_json(),
            )),
            Ok(Outcome::NotApplied(what)) => Err(not_applied_error(
                &command.command_id,
                command.kind_name(),
                &what,
            )),
            Ok(Outcome::InterruptUnchanged { .. }) => Err(dispatch_error(
                &command.command_id,
                command.kind_name(),
                &Cause::dispatch(command, None).to_json(),
            )),
            Err(error) => {
                let cause = Cause::dispatch(command, Some(error));
                Err(dispatch_error(
                    &command.command_id,
                    command.kind_name(),
                    &cause.to_json(),
                ))
            }
        })
    }

    async fn stop_subagent_inner(
        self: &Arc<Self>,
        command: &Command,
        run_id: &str,
        subagent_id: &str,
        limit: Option<&intake::Limit>,
    ) -> Result<Outcome, String> {
        let mut changes = self.db.changes();
        let db = self.db.clone();
        let read = command.clone();
        let run_id = run_id.to_owned();
        let subagent_id = subagent_id.to_owned();
        let scope = limit.cloned();
        let target = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                if let Some(receipt) = read_receipt(transaction, &read.command_id)? {
                    return Ok(Err(replay(&read, &receipt)));
                }
                if let Some(limit) = &scope
                    && let Some(Ok(thread)) = thread::read(transaction, &read.thread_id)?
                    && let Some(Refusal::Caused {
                        name,
                        message,
                        cause,
                    }) = limit.refusal(
                        &read.thread_id,
                        thread.text("runtimeMode").unwrap_or_default(),
                        thread.text("interactionMode").unwrap_or_default(),
                    )
                {
                    return Ok(Err(Outcome::Failed(Cause {
                        name,
                        message,
                        cause: Some(cause),
                    })));
                }
                target(transaction, &read.thread_id, &run_id, &subagent_id).map(|result| {
                    result.map_err(|error| {
                        Outcome::Failed(Cause::dispatch(&read, Some(error.into())))
                    })
                })
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let target = match target {
            Ok(target) => target,
            Err(outcome) => return Ok(outcome),
        };
        if let Some(target) = target {
            let session = self
                .turns
                .live_session(&target.session_id)
                .await
                .filter(|session| {
                    session.thread_id == command.thread_id
                        && session.driver == "claudeAgent"
                        && target.provider_thread["providerInstanceId"].as_str()
                            == Some(session.instance_id.as_str())
                        && session.runtime.supports(Operation::StopSubagent)
                })
                .ok_or("The requested native subagent has no live owning provider session.")?;
            tokio::time::timeout(STOP_TIMEOUT, async {
                session
                    .runtime
                    .run(
                        Operation::StopSubagent,
                        json!({
                            "threadId": command.thread_id,
                            "providerThread": target.provider_thread,
                            "subagent": target.task,
                        }),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                loop {
                    let db = self.db.clone();
                    let id = target.task["id"].as_str().unwrap_or_default().to_owned();
                    let current = tokio::task::spawn_blocking(move || {
                        db.read(|transaction| subagents::read(transaction, &id))
                    })
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                    let Some(current) = current.filter(|row| {
                        row["startedAt"] == target.task["startedAt"]
                            && row["runId"] == target.task["runId"]
                            && row["nativeTaskRef"] == target.task["nativeTaskRef"]
                    }) else {
                        return Err(
                            "The native subagent changed while Stop was in progress.".to_owned()
                        );
                    };
                    if !subagents::active(&current) {
                        return Ok(());
                    }
                    changes.changed().await.map_err(|error| error.to_string())?;
                }
            })
            .await
            .map_err(|_| "Claude did not confirm that the subagent stopped.".to_owned())??;
        }
        let this = self.clone();
        let command = command.clone();
        let limit = limit.cloned();
        tokio::task::spawn_blocking(move || {
            this.db.write(|transaction| {
                this.run_in_transaction(transaction, &command, &HashSet::new(), limit.as_ref())
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())
    }
}

struct Target {
    task: Map<String, Value>,
    provider_thread: Map<String, Value>,
    session_id: String,
}

fn target(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    subagent_id: &str,
) -> rusqlite::Result<Result<Option<Target>, &'static str>> {
    let invalid = "The requested native subagent cannot be stopped on this run.";
    let no_session = "The requested native subagent has no owning provider session.";
    let Some(task) = subagents::read(transaction, subagent_id)?.filter(|task| {
        task["threadId"] == thread_id
            && task["runId"] == run_id
            && task["origin"] == "provider_native"
            && task["driver"] == "claudeAgent"
            && task["nativeTaskRef"]["strength"] == "strong"
            && task["nativeTaskRef"]["nativeId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
    }) else {
        return Ok(Err(invalid));
    };
    if !subagents::active(&task) {
        return Ok(Ok(None));
    }
    let provider_thread_id: Option<String> = transaction.prepare_cached(
        "SELECT provider_thread_id FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND run_id = ?2"
    )?.query_row([thread_id, run_id], |row| row.get(0)).optional()?.flatten();
    let Some(provider_thread_id) = provider_thread_id else {
        return Ok(Err(no_session));
    };
    let Some(provider_thread) =
        control::provider_thread(transaction, &provider_thread_id)?.filter(|provider| {
            provider["appThreadId"] == thread_id
                && provider["driver"] == "claudeAgent"
                && provider["providerInstanceId"] == task["providerInstanceId"]
        })
    else {
        return Ok(Err(no_session));
    };
    let Some(session_id) = provider_thread["providerSessionId"].as_str() else {
        return Ok(Err(no_session));
    };
    Ok(Ok(Some(Target {
        task,
        session_id: session_id.to_owned(),
        provider_thread,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_requires_the_task_run_thread_and_matching_provider() {
        let scratch = tempfile::tempdir().unwrap();
        let db = Database::open(scratch.path()).unwrap();
        db.write(|tx| {
            tx.execute_batch(
                r#"INSERT INTO orchestration_v2_projection_runs
                   (run_id, thread_id, ordinal, provider, provider_thread_id, status, requested_at, payload_json)
                 VALUES ('run', 'parent', 1, 'claudeAgent', 'provider', 'running', '', '{}');
                 INSERT INTO orchestration_v2_projection_provider_threads
                   (provider_thread_id, thread_id, provider, provider_session_id, status, updated_at, payload_json)
                 VALUES ('provider', 'parent', 'claudeAgent', 'session', 'ready', '',
                    '{"appThreadId":"parent","driver":"claudeAgent","providerInstanceId":"instance","providerSessionId":"session"}');
                 INSERT INTO orchestration_v2_projection_subagents
                   (subagent_id, thread_id, run_id, parent_node_id, provider, origin, status, updated_at, payload_json)
                 VALUES ('agent', 'parent', 'run', 'parent-node', 'claudeAgent', 'provider_native', 'running', '',
                    '{"threadId":"parent","runId":"run","origin":"provider_native","driver":"claudeAgent",
                      "providerInstanceId":"instance","status":"running","nativeTaskRef":{"strength":"strong","nativeId":"native"}}');"#,
            )?;
            assert_eq!(target(tx, "parent", "run", "agent")?.unwrap().unwrap().session_id, "session");
            assert!(target(tx, "other", "run", "agent")?.is_err());
            assert!(target(tx, "parent", "old-run", "agent")?.is_err());
            tx.execute_batch("UPDATE orchestration_v2_projection_subagents
                SET payload_json = json_set(payload_json, '$.nativeTaskRef.strength', 'weak')")?;
            assert!(target(tx, "parent", "run", "agent")?.is_err());
            tx.execute_batch("UPDATE orchestration_v2_projection_subagents
                SET payload_json = json_set(payload_json, '$.nativeTaskRef.strength', 'strong', '$.status', 'cancelled')")?;
            assert!(target(tx, "parent", "run", "agent")?.unwrap().is_none());
            tx.execute_batch("UPDATE orchestration_v2_projection_subagents
                SET payload_json = json_set(payload_json, '$.status', 'running', '$.providerInstanceId', 'other')")?;
            assert!(target(tx, "parent", "run", "agent")?.is_err());
            Ok::<_, rusqlite::Error>(())
        }).unwrap();
    }
}
