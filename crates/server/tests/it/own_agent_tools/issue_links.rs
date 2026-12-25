use tern_protocol::shell::{ShellStreamItem, ThreadShell};

use super::*;

const LINK: &str = "link_issue";
const UNLINK: &str = "unlink_issue";

fn copied_link(forge: &FakeGitHub, number: u64) -> Value {
    json!({
        "projectId": "old-project", "tracker": "github", "host": forge.host,
        "scope": "ACME/Demo", "key": number.to_string(), "url": forge.url(&format!("ACME/Demo/issues/{number}")),
        "source": "manual", "displayKey": format!("#{number}"), "title": "Original title", "linkedAt": CREATED,
    })
}

fn seed_links(own: &Own, links: &Value) -> rusqlite::Result<()> {
    own.db.write(|tx| {
        tx.execute(
            "UPDATE orchestration_v2_projection_threads
         SET payload_json = json_set(payload_json, '$.issues', json(?1)) WHERE thread_id = ?2",
            rusqlite::params![links.to_string(), THREAD],
        )?;
        Ok(())
    })
}

fn events(own: &Own) -> TestResult<Vec<Value>> {
    let db = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut query = db.prepare(
        "SELECT payload_json FROM orchestration_events
         WHERE stream_id = ?1 AND event_type = 'thread.issue-synced' ORDER BY sequence",
    )?;
    query
        .query_map([THREAD], |row| row.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

/// The keys of the issues the thread links, as the last item of a shell stream that has the
/// thread says to a client.
fn streamed_links(items: &[Value]) -> TestResult<Option<Vec<String>>> {
    let keys = |thread: &ThreadShell| {
        let links = thread.issues.iter();
        links.map(|link| link.key.clone()).collect()
    };
    let mut last = None;
    for item in items {
        match serde_json::from_value(item.clone())? {
            ShellStreamItem::Snapshot { snapshot, .. } => {
                let mut threads = snapshot.threads.iter();
                if let Some(thread) = threads.find(|thread| thread.id.as_str() == THREAD) {
                    last = Some(keys(thread));
                }
            }
            ShellStreamItem::ThreadUpdated { thread, .. } if thread.id.as_str() == THREAD => {
                last = Some(keys(&thread));
            }
            _ => {}
        }
    }
    Ok(last)
}

/// Reads the shell stream until it says the thread links the issues `keys`.
async fn follow_links(socket: &mut Socket, shell: &mut Streamed, keys: &[&str]) -> TestResult {
    let linked = |items: &[Value]| {
        let links = streamed_links(items).ok().flatten();
        links.is_some_and(|links| links == keys)
    };
    collect(socket, 1, shell, linked, Duration::from_secs(10)).await?;
    let links = streamed_links(&shell.items)?;
    assert_eq!(links.as_deref().unwrap_or_default(), keys);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shell_stream_says_when_an_issue_is_linked_and_unlinked() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut client = live_agent(&own, &address, &mut socket).await?;
    seed_links(&own, &json!([copied_link(&forge, 11)]))?;

    let mut follower = open(&address).await?;
    let mut shell = Streamed::default();
    start_stream(&mut follower, 1, "orchestration.subscribeShell", &json!({})).await?;
    follow_links(&mut follower, &mut shell, &["11"]).await?;

    success(&client.invoke(LINK, json!({"key": "7"}), &[]).await?);
    follow_links(&mut follower, &mut shell, &["11", "7"]).await?;
    success(&client.invoke(UNLINK, json!({"key": "7"}), &[]).await?);
    follow_links(&mut follower, &mut shell, &["11"]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn link_and_unlink_preserve_copied_links_and_commit_only_changes() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut client = live_agent(&own, &address, &mut socket).await?;
    let manual = copied_link(&forge, 11);
    seed_links(&own, &json!([manual]))?;

    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    for name in [LINK, UNLINK] {
        let found = client
            .invoke("tool_search", json!({"query": name}), &proxy)
            .await?;
        let tool = &success(&found)["tools"][0];
        assert_eq!(tool["name"], name);
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    let url = forge.url("acme/demo/issues/7#issuecomment-7");
    let linked = client
        .invoke(
            "tool_call",
            json!({
                "name": LINK, "arguments": {"url": url, "key": "99"},
            }),
            &proxy,
        )
        .await?;
    assert_eq!(
        success(&linked),
        &json!({
            "projectId": PROJECT, "tracker": "github", "host": forge.host, "scope": "acme/demo", "key": "7",
            "url": url, "alreadyLinked": false,
        })
    );
    let before = own.shell.thread_shell(THREAD).unwrap()["issues"].clone();
    assert_eq!(before[0]["source"], "manual");
    assert_eq!(before[1]["source"], "agent");
    assert_eq!(before[1]["title"], "Synthetic issue");
    assert_eq!(before[1]["displayKey"], "#7");
    let repeat = client
        .invoke(LINK, json!({"key": " #7 ", "projectId": "same"}), &[])
        .await?;
    assert_eq!(success(&repeat)["alreadyLinked"], true);
    assert_eq!(own.shell.thread_shell(THREAD).unwrap()["issues"], before);
    assert_eq!(events(&own)?.len(), 1);

    let before_unlink = forge.counts()?.1;
    let removed = client.invoke(UNLINK, json!({"key": "7"}), &[]).await?;
    assert_eq!(success(&removed)["wasLinked"], true);
    assert_eq!(success(&removed)["url"], url);
    let missing = client.invoke(UNLINK, json!({"key": "7"}), &[]).await?;
    assert_eq!(success(&missing)["wasLinked"], false);
    assert!(success(&missing).get("url").is_none());
    assert_eq!(forge.counts()?.1, before_unlink);
    let listed = client.invoke(LINKS, json!({}), &[]).await?;
    assert_eq!(success(&listed)["issues"][0]["title"], "Original title");
    assert_eq!(success(&listed)["issues"].as_array().unwrap().len(), 1);

    let events = events(&own)?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["issues"][1]["url"], url);
    assert_eq!(events[1]["issues"], json!([manual]));

    let restored = tempfile::tempdir().unwrap();
    let restored_db = restored.path().join("userdata");
    std::fs::create_dir(&restored_db).unwrap();
    let restored_db = restored_db.join(own.db.path().file_name().unwrap());
    let db = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.execute("VACUUM INTO ?1", [restored_db.to_str().unwrap()])
        .unwrap();
    let (reopened, address) =
        start_own_with(restored.path(), scratch_tools(restored.path())).await?;
    let mut reader = read_only_client(&reopened, port(&address)?)?;
    reader.open().await?;
    let restored = reader
        .invoke(LINKS, json!({"threadId": THREAD}), &[])
        .await?;
    assert_eq!(success(&restored), success(&listed));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn mutations_enforce_owner_client_modes_and_repository_before_issue_lookup() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut reader = read_only_client(&own, port(&address)?)?;
    reader.open().await?;
    let mut writer = client_with_scope(&own, port(&address)?, "orchestration:operate")?;
    writer.open().await?;
    let mut owner = live_agent(&own, &address, &mut socket).await?;
    let mut non_owner = agent(&own, &address, THREAD).await?;

    for tool in [LINK, UNLINK] {
        let target = json!({"threadId": THREAD, "key": "7"});
        assert_eq!(
            refusal(&reader.invoke(tool, target.clone(), &[]).await?)?["code"],
            "capability_denied"
        );
        assert_eq!(
            refusal(&non_owner.invoke(tool, target, &[]).await?)?["code"],
            "parent_not_active"
        );
        assert_eq!(
            refusal(&writer.invoke(tool, json!({"key": "7"}), &[]).await?)?["_tag"],
            "IssueThreadRequiredError"
        );
        assert_eq!(
            refusal(
                &writer
                    .invoke(
                        tool,
                        json!({"threadId": THREAD,"key":"7"}),
                        &[("tern-mode-limit", "approval-required/plan")]
                    )
                    .await?
            )?["code"],
            "interaction_mode_escalation_denied",
        );
        assert_eq!(
            refusal(
                &owner
                    .invoke(tool, json!({"threadId":"other-thread","key":"7"}), &[])
                    .await?
            )?["_tag"],
            "IssueThreadNotFoundError",
        );
        for input in [
            json!({"url": forge.url("acme/unbound/issues/7")}),
            json!({"url": forge.url("acme/demo/issues/7"), "projectId": "other"}),
            json!({"url": "https://outside.invalid/acme/demo/issues/7"}),
            json!({"key": "0"}),
        ] {
            assert_eq!(
                refusal(&owner.invoke(tool, input, &[]).await?)?["_tag"],
                "IssueOperationError"
            );
        }
    }
    assert_eq!(forge.counts()?, (0, 0));
    assert!(events(&own)?.is_empty());
    assert_eq!(
        refusal(&owner.invoke(LINK, json!({"key": "9"}), &[]).await?)?["reason"],
        "unavailable"
    );
    assert_eq!(
        refusal(&owner.invoke(LINK, json!({"key": "404"}), &[]).await?)?["reason"],
        "not-found"
    );
    assert!(events(&own)?.is_empty());

    let mut other_writer = client_with_scope(&own, port(&address)?, "orchestration:operate")?;
    other_writer.open().await?;
    let target = json!({"threadId": THREAD, "key": "7"});
    let (one, two) = tokio::join!(
        writer.invoke(LINK, target.clone(), &[]),
        other_writer.invoke(LINK, target.clone(), &[])
    );
    assert_ne!(
        success(&one?)["alreadyLinked"],
        success(&two?)["alreadyLinked"]
    );
    let (one, two) = tokio::join!(
        writer.invoke(UNLINK, target.clone(), &[]),
        other_writer.invoke(UNLINK, target, &[])
    );
    assert_ne!(success(&one?)["wasLinked"], success(&two?)["wasLinked"]);
    assert_eq!(events(&own)?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn link_rechecks_live_access_and_binding_after_issue_lookup() -> TestResult {
    for interruption in ["thread-credential", "client-session", "mode", "repository"] {
        let base = tempfile::tempdir().unwrap();
        let pause = Arc::new(PauseLookup::default());
        let (own, address, mut socket, forge) = setup(base.path(), Some(pause.clone())).await?;
        let mut caller = if interruption == "client-session" {
            let mut client = client_with_scope(&own, port(&address)?, "orchestration:operate")?;
            client.open().await?;
            client
        } else {
            live_agent(&own, &address, &mut socket).await?
        };
        let session_id = own
            .access
            .authenticate_mcp_client(&caller.token, tern_server::own::mcp::now_ms())
            .map(|client| client.session_id);
        let pending = tokio::spawn(async move {
            caller
                .invoke(LINK, json!({"threadId": THREAD, "key": "7"}), &[])
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), pause.requested.notified())
            .await
            .unwrap();
        match interruption {
            "thread-credential" => own.turns.mcp.revoke_thread(THREAD),
            "client-session" => assert!(
                own.access
                    .revoke(&session_id.unwrap(), tern_server::own::mcp::now_ms())
                    .unwrap()
            ),
            "mode" => {
                own.db.write::<_, rusqlite::Error>(|tx| {
                    tx.execute(
                        "UPDATE orchestration_v2_projection_threads SET runtime_mode = 'auto',
                         payload_json = json_set(payload_json, '$.runtimeMode', 'auto') WHERE thread_id = ?1",
                        [THREAD],
                    )
                }).unwrap();
            }
            _ => git(
                &base.path().join(PROJECT),
                &["remote", "set-url", "origin", &forge.url("acme/other.git")],
            )
            .unwrap(),
        };
        pause.resume.notify_one();
        let rejected = refusal(&pending.await??)?;
        match interruption {
            "repository" => assert_eq!(rejected["_tag"], "IssueLinkFailedError"),
            "mode" => assert_eq!(rejected["code"], "runtime_mode_escalation_denied"),
            _ => assert_eq!(rejected["code"], "capability_denied"),
        }
        assert!(events(&own)?.is_empty());
        assert_eq!(
            own.shell.thread_shell(THREAD).unwrap()["issues"],
            Value::Null
        );
    }
    Ok(())
}
