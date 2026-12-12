use super::*;

const LINK: &str = "link_issue";
const UNLINK: &str = "unlink_issue";
const THREAD: &str = "issue-owner";
const PROJECT: &str = "issue-project";

async fn setup(
    base: &Path,
    pause: Option<Arc<PauseLookup>>,
) -> (Arc<Own>, String, Socket, FakeGitHub) {
    let (own, address) = start_own_with(base, scratch_tools(base)).await;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await;
    let forge = FakeGitHub::install_with_pause(&own, base, pause).await;
    for (id, repo) in [(PROJECT, "demo"), ("same", "demo"), ("other", "other")] {
        project(&mut socket, base, id, id).await;
        let root = base.join(id);
        repository(&root);
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                &forge.url(&format!("acme/{repo}.git")),
            ],
        );
    }
    dispatch(&mut socket, thread(THREAD, PROJECT, "Issue owner")).await;
    dispatch(&mut socket, thread("other-thread", PROJECT, "Other")).await;
    (own, address, socket, forge)
}

async fn live_agent(own: &Own, address: &str, socket: &mut Socket) -> McpClient {
    let mut changes = own.db.changes();
    dispatch(socket, replay::message(THREAD, 0)).await;
    tokio::time::timeout(Duration::from_secs(15), async {
        while own.shell.thread_shell(THREAD).unwrap()["activityRunStatus"] != "running" {
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let (token, _) = own
        .turns
        .mcp
        .issue(THREAD, fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port(address), &token);
    client.open().await;
    client
}

fn copied_link(forge: &FakeGitHub, number: u64) -> Value {
    json!({
        "projectId": "old-project", "tracker": "github", "host": forge.host,
        "scope": "ACME/Demo", "key": number.to_string(), "url": forge.url(&format!("ACME/Demo/issues/{number}")),
        "source": "manual", "displayKey": format!("#{number}"), "title": "Original title", "linkedAt": CREATED,
    })
}

fn seed_links(own: &Own, links: &Value) {
    own.db
        .write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "UPDATE orchestration_v2_projection_threads
         SET payload_json = json_set(payload_json, '$.issues', json(?1)) WHERE thread_id = ?2",
                rusqlite::params![links.to_string(), THREAD],
            )
        })
        .unwrap();
}

fn events(own: &Own) -> Vec<Value> {
    let db = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut query = db
        .prepare(
            "SELECT payload_json FROM orchestration_events
         WHERE stream_id = ?1 AND event_type = 'thread.issue-synced' ORDER BY sequence",
        )
        .unwrap();
    query
        .query_map([THREAD], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn link_and_unlink_preserve_copied_links_and_commit_only_changes() {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await;
    let mut client = live_agent(&own, &address, &mut socket).await;
    let manual = copied_link(&forge, 11);
    seed_links(&own, &json!([manual]));

    let proxy = [("t3-tool-exposure", "deferred-proxy")];
    for name in [LINK, UNLINK] {
        let found = client
            .invoke("tool_search", json!({"query": name}), &proxy)
            .await;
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
        .await;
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
        .await;
    assert_eq!(success(&repeat)["alreadyLinked"], true);
    assert_eq!(own.shell.thread_shell(THREAD).unwrap()["issues"], before);
    assert_eq!(events(&own).len(), 1);

    let before_unlink = forge.counts().1;
    let removed = client.invoke(UNLINK, json!({"key": "7"}), &[]).await;
    assert_eq!(success(&removed)["wasLinked"], true);
    assert_eq!(success(&removed)["url"], url);
    let missing = client.invoke(UNLINK, json!({"key": "7"}), &[]).await;
    assert_eq!(success(&missing)["wasLinked"], false);
    assert!(success(&missing).get("url").is_none());
    assert_eq!(forge.counts().1, before_unlink);
    let listed = client.invoke(LINKS, json!({}), &[]).await;
    assert_eq!(success(&listed)["issues"][0]["title"], "Original title");
    assert_eq!(success(&listed)["issues"].as_array().unwrap().len(), 1);

    let events = events(&own);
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
    let (reopened, address) = start_own_with(restored.path(), scratch_tools(restored.path())).await;
    let mut reader = read_only_client(&reopened, port(&address));
    reader.open().await;
    let restored = reader.invoke(LINKS, json!({"threadId": THREAD}), &[]).await;
    assert_eq!(success(&restored), success(&listed));
}

#[tokio::test(flavor = "multi_thread")]
async fn mutations_enforce_owner_client_modes_and_repository_before_issue_lookup() {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await;
    let mut reader = read_only_client(&own, port(&address));
    reader.open().await;
    let mut writer = client_with_scope(&own, port(&address), "orchestration:operate");
    writer.open().await;
    let mut owner = live_agent(&own, &address, &mut socket).await;
    let mut non_owner = agent(&own, &address, THREAD).await;

    for tool in [LINK, UNLINK] {
        let target = json!({"threadId": THREAD, "key": "7"});
        assert_eq!(
            refusal(&reader.invoke(tool, target.clone(), &[]).await)["code"],
            "capability_denied"
        );
        assert_eq!(
            refusal(&non_owner.invoke(tool, target, &[]).await)["code"],
            "parent_not_active"
        );
        assert_eq!(
            refusal(&writer.invoke(tool, json!({"key": "7"}), &[]).await)["_tag"],
            "IssueThreadRequiredError"
        );
        assert_eq!(
            refusal(
                &writer
                    .invoke(
                        tool,
                        json!({"threadId": THREAD,"key":"7"}),
                        &[("t3-mode-limit", "approval-required/plan")]
                    )
                    .await
            )["code"],
            "interaction_mode_escalation_denied",
        );
        assert_eq!(
            refusal(
                &owner
                    .invoke(tool, json!({"threadId":"other-thread","key":"7"}), &[])
                    .await
            )["_tag"],
            "IssueThreadNotFoundError",
        );
        for input in [
            json!({"url": forge.url("acme/unbound/issues/7")}),
            json!({"url": forge.url("acme/demo/issues/7"), "projectId": "other"}),
            json!({"url": "https://outside.invalid/acme/demo/issues/7"}),
            json!({"key": "0"}),
        ] {
            assert_eq!(
                refusal(&owner.invoke(tool, input, &[]).await)["_tag"],
                "IssueOperationError"
            );
        }
    }
    assert_eq!(forge.counts(), (0, 0));
    assert!(events(&own).is_empty());
    assert_eq!(
        refusal(&owner.invoke(LINK, json!({"key": "9"}), &[]).await)["reason"],
        "unavailable"
    );
    assert_eq!(
        refusal(&owner.invoke(LINK, json!({"key": "404"}), &[]).await)["reason"],
        "not-found"
    );
    assert!(events(&own).is_empty());

    let mut other_writer = client_with_scope(&own, port(&address), "orchestration:operate");
    other_writer.open().await;
    let target = json!({"threadId": THREAD, "key": "7"});
    let (one, two) = tokio::join!(
        writer.invoke(LINK, target.clone(), &[]),
        other_writer.invoke(LINK, target.clone(), &[])
    );
    assert_ne!(
        success(&one)["alreadyLinked"],
        success(&two)["alreadyLinked"]
    );
    let (one, two) = tokio::join!(
        writer.invoke(UNLINK, target.clone(), &[]),
        other_writer.invoke(UNLINK, target, &[])
    );
    assert_ne!(success(&one)["wasLinked"], success(&two)["wasLinked"]);
    assert_eq!(events(&own).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn link_rechecks_live_access_and_binding_after_issue_lookup() {
    for interruption in ["thread-credential", "client-session", "mode", "repository"] {
        let base = tempfile::tempdir().unwrap();
        let pause = Arc::new(PauseLookup::default());
        let (own, address, mut socket, forge) = setup(base.path(), Some(pause.clone())).await;
        let mut caller = if interruption == "client-session" {
            let mut client = client_with_scope(&own, port(&address), "orchestration:operate");
            client.open().await;
            client
        } else {
            live_agent(&own, &address, &mut socket).await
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
            ),
        };
        pause.resume.notify_one();
        let rejected = refusal(&pending.await.unwrap());
        match interruption {
            "repository" => assert_eq!(rejected["_tag"], "IssueLinkFailedError"),
            "mode" => assert_eq!(rejected["code"], "runtime_mode_escalation_denied"),
            _ => assert_eq!(rejected["code"], "capability_denied"),
        }
        assert!(events(&own).is_empty());
        assert_eq!(
            own.shell.thread_shell(THREAD).unwrap()["issues"],
            Value::Null
        );
    }
}
