use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::{AdapterError, ids};

use super::thread_config::ThreadConfig;
use super::{NAME, failure, native_error, required};
use crate::methods::ThreadResume;
use crate::{Error, Session};

pub(super) async fn read(app: &Session, input: &Value) -> Result<Value, AdapterError> {
    let provider = &input["providerThread"];
    let id = required(&provider["nativeThreadRef"], "nativeId")?;
    let thread = read_thread(app, id, true).await?;
    let mut provider = provider.clone();
    apply_updated_at(&mut provider, &thread);
    Ok(snapshot(provider, Some(thread)))
}

pub(super) async fn rollback(
    app: &Session,
    input: &Value,
    cwd: &str,
    thread_config: &ThreadConfig,
) -> Result<Value, AdapterError> {
    let provider = &input["providerThread"];
    let id = required(&provider["nativeThreadRef"], "nativeId")?;
    let turns = input["providerThreadTurns"]
        .as_array()
        .ok_or_else(|| failure("The recorded Codex thread turns are missing."))?;
    let target = &input["target"];
    let (head, ordinal) = match target["type"].as_str() {
        Some("thread_start") => (Value::Null, None),
        Some("provider_turn") => {
            let kept = &target["providerTurn"];
            if kept["providerThreadId"] != provider["id"] {
                return Err(failure(
                    "The rollback boundary belongs to a different thread.",
                ));
            }
            let recorded = turns
                .iter()
                .find(|turn| turn["id"] == kept["id"] && turn["providerThreadId"] == provider["id"])
                .ok_or_else(|| failure("The rollback boundary is missing from recorded turns."))?;
            if recorded["nativeTurnRef"] != kept["nativeTurnRef"] {
                return Err(failure("The recorded Codex rollback boundary changed."));
            }
            (kept["nativeTurnRef"].clone(), Some(turn_ordinal(recorded)?))
        }
        _ => return Err(failure("Unknown Codex rollback boundary.")),
    };
    let removed = native_turns_after(turns, &provider["id"], ordinal)?;
    let mut provider = provider.clone();
    provider["nativeConversationHeadRef"] = head.clone();
    provider["status"] = json!("idle");
    if removed.is_empty() {
        return Ok(snapshot(provider, None));
    }

    let metadata = paginated_thread(app, id).await?;
    if metadata["status"]["type"] == "notLoaded" {
        let config = provider["appThreadId"].as_str();
        let config = match config {
            Some(thread) => Some(thread_config.for_thread(app, thread, cwd).await),
            None => None,
        };
        app.resume_thread_with(ThreadResume {
            thread_id: id.to_owned(),
            cwd: cwd.to_owned(),
            exclude_turns: true,
            model: None,
            config,
        })
        .await
        .map_err(native_error)?;
    }
    let boundary = match head["nativeId"].as_str() {
        Some(kept) => RevertBoundary::After(kept),
        None => RevertBoundary::Known(removed),
    };
    let thread = revert(app, id, boundary).await?;
    apply_updated_at(&mut provider, &thread);
    Ok(snapshot(provider, Some(thread)))
}

pub(super) async fn fork(
    app: &Session,
    input: &Value,
    session_id: &str,
    instance: &str,
    session_cwd: &str,
    thread_config: &ThreadConfig,
) -> Result<(String, Value), AdapterError> {
    let source = &input["sourceProviderThread"];
    let native = required(&source["nativeThreadRef"], "nativeId")?;
    let target = required(input, "targetThreadId")?;
    let (last, count) = if let Some(boundary) = input["providerTurnId"].as_str() {
        let turns = input["sourceProviderTurns"]
            .as_array()
            .ok_or_else(|| failure("The Codex fork boundary requires recorded source turns."))?;
        let kept = turns
            .iter()
            .find(|turn| turn["id"] == boundary && turn["providerThreadId"] == source["id"])
            .ok_or_else(|| failure("The Codex fork boundary is not in the source thread."))?;
        match kept["nativeTurnRef"]["nativeId"].as_str() {
            Some(id) => (Some(id), 0),
            None => (
                None,
                native_turns_after(turns, &source["id"], Some(turn_ordinal(kept)?))?.len(),
            ),
        }
    } else {
        (None, 0)
    };
    let cwd = input["runtimePolicy"]["cwd"]
        .as_str()
        .unwrap_or(session_cwd);
    let config = thread_config.for_thread(app, target, cwd).await;
    let mut params = json!({"threadId": native, "excludeTurns": true, "config": config});
    if let Some(last) = last {
        params["lastTurnId"] = json!(last);
    }
    if let Some(cwd) = input["runtimePolicy"]["cwd"].as_str() {
        params["cwd"] = json!(cwd);
    }
    if let Some(model) = input["modelSelection"]["model"].as_str() {
        params["model"] = json!(model);
    }
    let client = app.client();
    let result = match client.request("thread/fork", params.clone()).await {
        Err(Error::Rpc(error)) if crate::session::archived(&error.message) => {
            client
                .request("thread/unarchive", json!({"threadId": native}))
                .await
                .map_err(native_error)?;
            client.request("thread/fork", params).await
        }
        outcome => outcome,
    }
    .map_err(native_error)?;
    let mut thread = result["thread"].clone();
    let id = required(&thread, "id")?.to_owned();
    if id == native {
        return Err(failure("Codex returned the source thread as the fork."));
    }
    if count > 0 {
        let adjusted = async {
            paginated_thread(app, &id).await?;
            revert(app, &id, RevertBoundary::Count(count)).await
        }
        .await;
        match adjusted {
            Ok(reverted) => thread = reverted,
            Err(error) => {
                let _ = app.close_thread(&id).await;
                return Err(error);
            }
        }
    }
    let now = format!("{:.3}", jiff::Timestamp::now());
    let created = timestamp(&thread["createdAt"]).unwrap_or(now);
    let updated = timestamp(&thread["updatedAt"]).unwrap_or_else(|| created.clone());
    let mut from = json!({"providerThreadId": source["id"]});
    if let Some(turn) = input["providerTurnId"].as_str() {
        from["providerTurnId"] = json!(turn);
    }
    Ok((
        id.clone(),
        json!({
            "id": ids::provider_thread(NAME, &id), "driver": NAME,
            "providerInstanceId": instance, "providerSessionId": session_id,
            "appThreadId": target, "ownerNodeId": input["ownerNodeId"],
            "nativeThreadRef": {"driver": NAME, "nativeId": id, "strength": "strong"},
            "nativeConversationHeadRef": null, "status": "idle",
            "firstRunOrdinal": null, "lastRunOrdinal": null, "handoffIds": [],
            "forkedFrom": from, "createdAt": created, "updatedAt": updated,
        }),
    ))
}

enum RevertBoundary<'a> {
    After(&'a str),
    Known(HashSet<String>),
    Count(usize),
}

async fn revert(
    app: &Session,
    id: &str,
    boundary: RevertBoundary<'_>,
) -> Result<Value, AdapterError> {
    tokio::time::timeout(Duration::from_secs(30), revert_paginated(app, id, boundary))
        .await
        .map_err(|_| failure("Codex did not finish the native rollback before the deadline."))?
}

async fn revert_paginated(
    app: &Session,
    id: &str,
    mut boundary: RevertBoundary<'_>,
) -> Result<Value, AdapterError> {
    let mut oldest = None;
    let mut cursor = None;
    let mut visited = HashSet::new();
    // Bound even a provider that always produces a new cursor.
    for _ in 0..1_000 {
        if !visited.insert(cursor.clone()) {
            return Err(failure(
                "Codex thread history pagination repeated a cursor.",
            ));
        }
        let limit = match boundary {
            RevertBoundary::Count(remaining) => remaining.min(100),
            _ => 100,
        };
        let page = app.client().request("thread/turns/list", json!({
            "threadId": id, "cursor": cursor, "limit": limit, "sortDirection": "desc", "itemsView": "summary",
        })).await.map_err(native_error)?;
        let turns = page["data"]
            .as_array()
            .ok_or_else(|| failure("Invalid Codex thread history page."))?;
        for turn in turns {
            let turn_id = required(turn, "id")?;
            match &mut boundary {
                RevertBoundary::After(kept) => {
                    if *kept == turn_id {
                        return revert_before(app, id, oldest).await;
                    }
                    oldest = Some(turn_id.to_owned());
                }
                RevertBoundary::Known(known) => {
                    if known.remove(turn_id) {
                        oldest = Some(turn_id.to_owned());
                    }
                    if known.is_empty() {
                        return revert_before(app, id, oldest).await;
                    }
                }
                RevertBoundary::Count(remaining) => {
                    *remaining -= 1;
                    if *remaining == 0 {
                        return revert_before(app, id, Some(turn_id.to_owned())).await;
                    }
                }
            }
        }
        cursor = page["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return match boundary {
                RevertBoundary::Known(_) => revert_before(app, id, oldest).await,
                _ => Err(failure(
                    "The requested boundary is missing from Codex thread history.",
                )),
            };
        }
    }
    Err(failure(
        "Codex thread history exceeded the pagination limit.",
    ))
}

async fn revert_before(
    app: &Session,
    id: &str,
    oldest: Option<String>,
) -> Result<Value, AdapterError> {
    let Some(before) = oldest else {
        return read_thread(app, id, false).await;
    };
    let response = app
        .client()
        .request(
            "thread/revert",
            json!({"threadId": id, "beforeTurnId": before}),
        )
        .await
        .map_err(native_error)?;
    checked_thread(response, id)
}

async fn paginated_thread(app: &Session, id: &str) -> Result<Value, AdapterError> {
    let thread = read_thread(app, id, false).await?;
    if thread["historyMode"] != "paginated" {
        return Err(failure(
            "Codex cannot revert the legacy history of this thread.",
        ));
    }
    Ok(thread)
}

async fn read_thread(app: &Session, id: &str, include_turns: bool) -> Result<Value, AdapterError> {
    let response = app
        .client()
        .request(
            "thread/read",
            json!({"threadId": id, "includeTurns": include_turns}),
        )
        .await
        .map_err(native_error)?;
    checked_thread(response, id)
}

fn checked_thread(response: Value, id: &str) -> Result<Value, AdapterError> {
    if response["thread"]["id"] != id {
        return Err(failure(
            "The Codex response did not match the requested thread.",
        ));
    }
    Ok(response["thread"].clone())
}

fn native_turns_after(
    turns: &[Value],
    thread: &Value,
    boundary: Option<u64>,
) -> Result<HashSet<String>, AdapterError> {
    let mut native = HashSet::new();
    for turn in turns {
        if &turn["providerThreadId"] != thread
            || !matches!(
                turn["status"].as_str(),
                Some("completed" | "interrupted" | "failed" | "cancelled")
            )
        {
            continue;
        }
        if let Some(id) = turn["nativeTurnRef"]["nativeId"].as_str()
            && (boundary.is_none() || turn_ordinal(turn)? > boundary.unwrap_or_default())
        {
            native.insert(id.to_owned());
        }
    }
    Ok(native)
}

fn turn_ordinal(turn: &Value) -> Result<u64, AdapterError> {
    turn["ordinal"]
        .as_u64()
        .ok_or_else(|| failure("Invalid recorded Codex turn ordinal."))
}

fn snapshot(provider: Value, thread: Option<Value>) -> Value {
    let mut result = json!({"providerThread": provider, "messages": [], "runtimeRequests": []});
    if let Some(thread) = thread {
        result["providerPayload"] = thread;
    }
    result
}

fn apply_updated_at(provider: &mut Value, thread: &Value) {
    if let Some(updated) = timestamp(&thread["updatedAt"]) {
        provider["updatedAt"] = json!(updated);
    }
}

fn timestamp(value: &Value) -> Option<String> {
    let timestamp = jiff::Timestamp::from_second(value.as_i64()?).ok()?;
    Some(format!("{timestamp:.3}"))
}
