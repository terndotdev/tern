use super::*;

const INTERRUPT: &str = "tern_thread_interrupt";
const PROJECT: &str = "p-main";

fn caller(own: &Own, port: u16, thread: &str, provider: &str) -> McpClient {
    let (token, _) = own.turns.mcp.issue(thread, provider, false, false, false);
    McpClient::new(port, &token)
}

fn run_record(own: &Own, thread: &str, ordinal: i64) -> TestResult<Value> {
    use rusqlite::OptionalExtension;
    let payload: Option<String> = own.db.read(|transaction| {
        transaction.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND ordinal = ?2",
            rusqlite::params![thread, ordinal],
            |row| row.get(0),
        ).optional()
    })?;
    Ok(match payload {
        Some(payload) => serde_json::from_str(&payload)?,
        None => Value::Null,
    })
}

pub(super) async fn wait_run(
    own: &Own,
    thread: &str,
    ordinal: i64,
    status: &str,
) -> TestResult<Value> {
    match tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let run = run_record(own, thread, ordinal)?;
            if run["status"] == status {
                return Ok(run);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    {
        Ok(run) => run,
        Err(_) => Err(format!(
            "{thread} run {ordinal} did not become {status}: {}",
            run_record(own, thread, ordinal)?
        )
        .into()),
    }
}

/// Waits until each thread's provider turn is stored. A run turns `running` before its
/// provider's first event is stored. Until then an interrupt ends the run without asking the
/// provider, and the event still changes the thread's records, its `updatedAt` too.
pub(super) async fn turns_stored(own: &Own, threads: &[&str]) -> TestResult {
    for thread in threads {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !own.db.read(|tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
                     WHERE thread_id = ?1)",
                    [thread],
                    |row| row.get::<_, bool>(0),
                )
            })? {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            TestResult::Ok(())
        })
        .await
        .map_err(|_| format!("{thread}'s provider turn was not stored"))??;
    }
    Ok(())
}

async fn enqueue(socket: &mut Socket, target: &str, number: usize) -> TestResult {
    let mut message = replay::message(target, number);
    message["dispatchMode"] = json!({"type": "queue_after_active"});
    message
        .as_object_mut()
        .ok_or("queued message fixture must be an object")?
        .remove("deliveryIntent");
    dispatch(socket, message).await?;
    Ok(())
}

fn links(own: &Own, thread: &str) -> TestResult<Value> {
    let record: String = own.db.read(|transaction| {
        transaction.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread],
            |row| row.get(0),
        )
    })?;
    Ok(serde_json::from_str::<Value>(&record)?["pullRequests"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupt_targets_the_run_and_stop_holds_the_queue_and_ends_the_watch() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), PROJECT, "Interrupt fixture").await?;
    for id in ["caller", "target", "idle"] {
        dispatch(&mut socket, thread(id, PROJECT, id)).await?;
    }
    dispatch(&mut socket, replay::message("caller", 0)).await?;
    let caller_run = wait_run(&own, "caller", 1, "running").await?;
    let mut client = caller(&own, port(&address)?, "caller", fake_provider::INSTANCE);
    client.open().await?;
    let local = client
        .invoke(INTERRUPT, json!({"threadId": "idle"}), &[])
        .await?;
    assert_eq!(
        success(&local),
        &json!({"threadId": "idle", "runId": null, "status": "no_active_run"})
    );
    let remote = client
        .invoke(
            INTERRUPT,
            json!({"threadId": "idle", "environmentId": "other"}),
            &[],
        )
        .await?;
    assert_eq!(remote["result"]["isError"], true);
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let search = client
        .invoke("tool_search", json!({"query": INTERRUPT}), &proxy)
        .await?;
    assert_eq!(success(&search)["tools"][0]["name"], INTERRUPT);

    let target = "target";
    dispatch(&mut socket, replay::message(target, 0)).await?;
    let first = wait_run(&own, target, 1, "running").await?;
    turns_stored(&own, &[target]).await?;
    enqueue(&mut socket, target, 1).await?;
    let queued = wait_run(&own, target, 2, "queued").await?;
    let cancel = client
        .invoke(
            INTERRUPT,
            json!({"threadId": target, "runId": queued["id"]}),
            &[],
        )
        .await?;
    assert_eq!(
        success(&cancel),
        &json!({"threadId": target, "runId": queued["id"], "status": "interrupt_requested"})
    );
    assert_eq!(run_record(&own, target, 2)?["status"], "cancelled");
    let unknown = client
        .invoke(
            INTERRUPT,
            json!({"threadId": target, "runId": caller_run["id"]}),
            &[],
        )
        .await?;
    assert_eq!(refusal(&unknown)?["code"], "run_not_found");
    assert_eq!(run_record(&own, target, 1)?["status"], "running");

    let watched = own
        .threads
        .dispatch(&json!({
            "type": "thread.pull-request.watch", "commandId": "interrupt-watch", "threadId": target,
            "host": "github.com", "repository": "example/fixture", "number": 12,
            "watching": true, "until": "merged",
            "link": {"url": "https://github.com/example/fixture/pull/12", "source": "agent"},
        }))
        .await;
    assert!(
        matches!(watched, tern_server_wire::Answer::Exit(Ok(_))),
        "{watched:?}"
    );
    let watch = links(&own, target)?[0]["watch"].clone();
    assert!(watch.is_object());
    enqueue(&mut socket, target, 2).await?;
    let next = wait_run(&own, target, 3, "queued").await?;
    let interrupt =
        json!({"threadId": target, "reason": "Switch tasks", "clientRequestId": "same"});
    let requested = client
        .invoke(
            "tool_call",
            json!({"name": INTERRUPT, "arguments": interrupt}),
            &proxy,
        )
        .await?;
    assert_eq!(
        success(&requested),
        &json!({"threadId": target, "runId": first["id"], "status": "interrupt_requested"})
    );
    wait_run(&own, target, 1, "interrupted").await?;
    wait_run(&own, target, 3, "running").await?;
    assert_eq!(links(&own, target)?[0]["watch"], watch);
    let reason: String = own.db.read(|transaction| {
        transaction.query_row(
            "SELECT json_extract(payload_json, '$.message') FROM orchestration_v2_projection_turn_items
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request'",
            rusqlite::params![target, first["id"].as_str().unwrap()],
            |row| row.get(0),
        )
    }).unwrap();
    assert_eq!(reason, "Stopped by an agent: Switch tasks");

    // A duplicate after the next run starts must report its original target.
    let retry = client.invoke(INTERRUPT, interrupt, &[]).await?;
    assert_eq!(success(&retry), success(&requested));
    let expired = client
        .invoke(
            INTERRUPT,
            json!({"threadId": target, "runId": first["id"]}),
            &[],
        )
        .await?;
    assert_eq!(success(&expired)["status"], "interrupted");
    assert_eq!(run_record(&own, target, 3)?["status"], "running");

    // Simulate delivery of an old provider effect after a different run starts on its session.
    let request: String = own
        .db
        .read(|transaction| {
            transaction.query_row(
                "SELECT payload_json FROM orchestration_v2_effect_outbox
             WHERE thread_id = ?1 AND effect_type = 'provider-turn.interrupt'",
                [target],
                |row| row.get(0),
            )
        })
        .unwrap();
    own.turns
        .interrupt(target, &serde_json::from_str(&request).unwrap(), true)
        .await
        .unwrap();
    assert_eq!(run_record(&own, target, 3)?["status"], "running");

    enqueue(&mut socket, target, 3).await?;
    let deferred = wait_run(&own, target, 4, "queued").await?;
    let stop = json!({"threadId": target, "runId": "ignored-stale-id", "stop": true, "clientRequestId": "same"});
    let stopped = client.invoke(INTERRUPT, stop.clone(), &[]).await?;
    assert_eq!(
        success(&stopped),
        &json!({"threadId": target, "runId": next["id"], "status": "interrupt_requested"})
    );
    wait_run(&own, target, 3, "interrupted").await?;
    let held = run_record(&own, target, 4)?;
    assert_eq!(held["id"], deferred["id"]);
    assert_eq!(held["status"], "queued");
    assert_eq!(held["queueHeld"], true);
    assert_eq!(links(&own, target)?[0]["endedWatch"], watch);
    let retry = client.invoke(INTERRUPT, stop, &[]).await?;
    assert_eq!(success(&retry), success(&stopped));
    assert_eq!(run_record(&own, "caller", 1)?["status"], "running");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupt_checks_the_caller_and_target_modes() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), PROJECT, "Interrupt permissions").await?;
    for id in ["idle", "plan", "target", "privileged"] {
        let mut create = thread(id, PROJECT, id);
        if id == "privileged" {
            create["runtimeMode"] = json!("full-access");
        }
        if id == "plan" {
            create["interactionMode"] = json!("plan");
        }
        dispatch(&mut socket, create).await?;
        if id != "idle" {
            dispatch(&mut socket, replay::message(id, 0)).await?;
            wait_run(&own, id, 1, "running").await?;
        }
    }
    let port = port(&address)?;
    let input = json!({"threadId": "target"});
    let mut outsider = read_only_client(&own, port)?;
    outsider.open().await?;
    assert_eq!(
        refusal(&outsider.invoke(INTERRUPT, input.clone(), &[]).await?)?["code"],
        "capability_denied"
    );
    for (thread, provider) in [
        ("idle", fake_provider::INSTANCE),
        ("target", "other-provider"),
    ] {
        let mut agent = caller(&own, port, thread, provider);
        agent.open().await?;
        assert_eq!(
            refusal(&agent.invoke(INTERRUPT, input.clone(), &[]).await?)?["code"],
            "parent_not_active"
        );
    }
    let mut agent = caller(&own, port, "plan", fake_provider::INSTANCE);
    agent.open().await?;
    let refused = agent.invoke(INTERRUPT, input, &[]).await?;
    assert_eq!(
        refusal(&refused)?["code"],
        "interaction_mode_escalation_denied"
    );
    let refused = agent
        .invoke(
            INTERRUPT,
            json!({"threadId": "privileged", "stop": true}),
            &[],
        )
        .await?;
    assert_eq!(refusal(&refused)?["code"], "runtime_mode_escalation_denied");
    assert_eq!(run_record(&own, "target", 1)?["status"], "running");
    assert_eq!(run_record(&own, "privileged", 1)?["status"], "running");

    let plan = run_record(&own, "plan", 1)?;
    let self_interrupt = agent
        .invoke(
            INTERRUPT,
            json!({"threadId": "plan", "runId": plan["id"]}),
            &[],
        )
        .await?;
    assert_eq!(success(&self_interrupt)["status"], "interrupt_requested");
    wait_run(&own, "plan", 1, "interrupted").await?;
    Ok(())
}
