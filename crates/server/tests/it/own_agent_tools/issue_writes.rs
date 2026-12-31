use std::time::Duration;

use super::*;

const CREATE: &str = "create_issue";
const COMMENT: &str = "comment_on_issue";
const STATE: &str = "set_issue_state";
const PROXY: [(&str, &str); 1] = [("tern-tool-exposure", "deferred-proxy")];

async fn invoke(client: &mut McpClient, name: &str, input: Value, proxy: bool) -> McpResult<Value> {
    if proxy {
        client
            .invoke(
                "tool_call",
                json!({"name": name, "arguments": input}),
                &PROXY,
            )
            .await
    } else {
        client.invoke(name, input, &[]).await
    }
}

fn writes(forge: &FakeGitHub) -> TestResult<Vec<(Method, String, Value)>> {
    Ok(forge
        .rest
        .lock()
        .map_err(|_| "fake GitHub REST lock is poisoned")?
        .requests
        .iter()
        .filter(|(method, _, _)| method != Method::GET)
        .cloned()
        .collect())
}

fn external_writer(own: &Own, address: &str) -> TestResult<McpClient> {
    let issued = own
        .access
        .issue(
            &Issue {
                subject: tern_server::auth::MCP_CLIENT_SUBJECT,
                scopes: &[
                    "orchestration:operate".to_owned(),
                    "source-control:write".to_owned(),
                ],
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &AuthClient::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .map_err(|error| format!("could not issue external MCP writer token: {error:?}"))?;
    Ok(McpClient::new(port(address)?, &issued.token))
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_lifecycle_through_direct_and_deferred_proxy_calls() -> TestResult {
    for proxy in [false, true] {
        let base = tempfile::tempdir().unwrap();
        let (own, address, mut socket, forge) = setup(base.path(), None).await?;
        let mut client = live_agent(&own, &address, &mut socket).await?;
        let visible = if proxy {
            for name in [CREATE, COMMENT, STATE] {
                let found = client
                    .invoke("tool_search", json!({"query": name}), &PROXY)
                    .await?;
                let tool = &success(&found)["tools"][0];
                assert_eq!(tool["name"], name);
                assert_eq!(tool["inputSchema"]["type"], "object");
            }
            None
        } else {
            let (status, listed) = client
                .post(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), &[])
                .await?;
            assert_eq!(status, 200);
            listed["result"]["tools"].as_array().cloned()
        };
        if let Some(tools) = visible {
            for name in [CREATE, COMMENT, STATE] {
                let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
                assert_eq!(tool["annotations"]["idempotentHint"], name == STATE);
                assert_eq!(tool["annotations"]["readOnlyHint"], false);
            }
        }
        let detail = invoke(&mut client, READ, json!({"key": "7"}), proxy).await?;
        assert_eq!(success(&detail)["writable"], true);
        let states = success(&detail)["states"].as_array().unwrap();
        assert_eq!(
            states
                .iter()
                .map(|state| state["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["Open", "Completed", "Not planned"],
        );
        let duplicate = invoke(&mut client, READ, json!({"key": "11"}), proxy).await?;
        assert_eq!(success(&duplicate)["state"]["category"], "closed");
        assert_eq!(success(&duplicate)["state"]["closeReason"], "duplicate");

        let before = forge.counts()?;
        let rest_before = forge.rest.lock().unwrap().requests.len();
        let request = invoke(
            &mut client,
            STATE,
            json!({"key": "7", "state": "Duplicate"}),
            proxy,
        )
        .await?;
        assert_eq!(
            refusal(&request)?["message"],
            "Pass Open, Completed, or Not planned as state."
        );
        assert_eq!(forge.counts()?, before);
        assert_eq!(forge.rest.lock().unwrap().requests.len(), rest_before);

        let input = json!({
            "title": "  Fake issue  ", "scope": " ACME/Demo ",
            "body": " \n~~~example\n~~~\n",
            "assignees": [" fixture-user "], "labels": [" bug "],
        });
        let created = invoke(&mut client, CREATE, input.clone(), proxy).await?;
        let issue = success(&created);
        let url = forge.url("acme/demo/issues/8");
        assert_eq!(
            issue,
            &json!({
                "projectId": PROJECT, "tracker": "github", "host": forge.host, "scope": "acme/demo",
                "key": "8", "url": url, "displayKey": "#8",
            })
        );
        let duplicate = invoke(&mut client, CREATE, input, proxy).await?;
        assert_eq!(success(&duplicate)["key"], "9");
        let comment = json!({"url": url, "key":"7", "body": " Query?\n ", "audience": "public"});
        for _ in 0..2 {
            let result = invoke(&mut client, COMMENT, comment.clone(), proxy).await?;
            assert_eq!(success(&result)["url"], url);
            assert_eq!(success(&result)["key"], "8");
        }
        for state in [" Not planned ", "Not planned"] {
            let result =
                invoke(&mut client, STATE, json!({"key":"#8","state":state}), proxy).await?;
            assert_eq!(success(&result)["key"], "8");
            assert!(success(&result).get("url").is_none());
        }
        let refused = invoke(
            &mut client,
            STATE,
            json!({"key":"8","state":"Completed"}),
            proxy,
        )
        .await?;
        assert!(
            refusal(&refused)?["message"]
                .as_str()
                .unwrap()
                .contains("Reopen")
        );
        for state in ["Open", "Completed"] {
            let result =
                invoke(&mut client, STATE, json!({"url":url,"state":state}), proxy).await?;
            assert_eq!(success(&result)["url"], url);
        }
        let writes = writes(&forge)?;
        assert_eq!(writes.len(), 7);
        assert_eq!(
            writes[0].2,
            json!({
                "title":"Fake issue","body":" \n~~~example\n~~~\n","labels":["bug"],"assignees":["fixture-user"],
            })
        );
        assert_eq!(writes[2].1, "/api/v3/repos/acme/demo/issues/8/comments");
        assert_eq!(writes[2].2, json!({"body":" Query?\n "}));
        assert_eq!(
            writes[4].2,
            json!({"state":"closed","state_reason":"not_planned"})
        );
        assert_eq!(writes[5].2, json!({"state":"open"}));
        assert_eq!(
            writes[6].2,
            json!({"state":"closed","state_reason":"completed"})
        );
        assert_eq!(forge.counts()?.0, 13);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_issue_calls_never_read_credentials_or_send_a_write() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut reader = read_only_client(&own, port(&address)?)?;
    reader.open().await?;
    let mut no_scope = client_with_scope(&own, port(&address)?, "orchestration:operate")?;
    no_scope.open().await?;
    let mut writer = external_writer(&own, &address)?;
    writer.open().await?;
    let mut owner = live_agent(&own, &address, &mut socket).await?;
    let mut inactive = agent(&own, &address, THREAD).await?;

    for client in [&mut reader, &mut no_scope] {
        let call = client
            .invoke(
                CREATE,
                json!({"projectId": PROJECT, "title":"Blocked"}),
                &[],
            )
            .await?;
        assert_eq!(refusal(&call)?["code"], "capability_denied");
    }
    let inactive = inactive
        .invoke(COMMENT, json!({"key":"7","body":"Blocked"}), &[])
        .await?;
    assert_eq!(refusal(&inactive)?["code"], "parent_not_active");
    let absent = writer
        .invoke(CREATE, json!({"title":"Blocked"}), &[])
        .await?;
    assert_eq!(refusal(&absent)?["_tag"], "IssueProjectRequiredError");
    let plan = writer
        .invoke(
            CREATE,
            json!({"projectId":PROJECT,"title":"Blocked"}),
            &[("tern-mode-limit", "approval-required/plan")],
        )
        .await?;
    assert_eq!(
        refusal(&plan)?["code"],
        "interaction_mode_escalation_denied"
    );
    for (tool, input) in [
        (CREATE, json!({"scope":"acme/other","title":"Blocked"})),
        (CREATE, json!({"projectId":"missing","title":"Blocked"})),
        (
            COMMENT,
            json!({"key":"7","audience":"internal","body":"Blocked"}),
        ),
        (COMMENT, json!({"key":"0","body":"Blocked"})),
        (
            COMMENT,
            json!({"url":forge.url("acme/demo/pull/7"),"body":"Blocked"}),
        ),
        (
            COMMENT,
            json!({"url":forge.url("acme/demo/issues/7/extra"),"body":"Blocked"}),
        ),
        (
            COMMENT,
            json!({"url":forge.url("acme/unbound/issues/7"),"body":"Blocked"}),
        ),
        (
            COMMENT,
            json!({"url":"https://outside.invalid/acme/demo/issues/7","body":"Blocked"}),
        ),
        (
            STATE,
            json!({"url":forge.url("acme/demo/issues/7"),"projectId":"other","state":"Open"}),
        ),
        (STATE, json!({"key":"7","state":"Triage"})),
    ] {
        assert_eq!(
            invoke(&mut owner, tool, input, true).await?["result"]["isError"],
            true
        );
    }
    let foreign_thread = owner
        .invoke(
            COMMENT,
            json!({"key":"7","body":"Blocked","threadId":"other-thread"}),
            &[],
        )
        .await?;
    assert_eq!(foreign_thread["error"]["code"], -32602);
    assert_eq!(forge.counts()?, (0, 0));
    assert!(forge.rest.lock().unwrap().requests.is_empty());

    for key in ["9", "10", "404"] {
        let result = writer
            .invoke(
                COMMENT,
                json!({"projectId":PROJECT,"key":key,"body":"Blocked"}),
                &[],
            )
            .await?;
        assert_eq!(refusal(&result)?["reason"], "not-found");
    }
    assert!(writes(&forge)?.is_empty());
    let posted = writer
        .invoke(
            COMMENT,
            json!({"projectId":PROJECT,"key":"7","body":"Allowed"}),
            &[],
        )
        .await?;
    assert_eq!(success(&posted)["key"], "7");
    assert_eq!(writes(&forge)?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_recheck_authority_and_repository_after_preflight() -> TestResult {
    for change in [
        "credential",
        "ownership",
        "mode",
        "runtime",
        "session",
        "scope",
        "project",
        "remote",
    ] {
        let base = tempfile::tempdir().unwrap();
        let pause = Arc::new(PauseLookup::default());
        let (own, address, mut socket, forge) = setup(base.path(), Some(pause.clone())).await?;
        let external = matches!(change, "session" | "scope");
        let mut client = if external {
            let mut client = external_writer(&own, &address)?;
            client.open().await?;
            client
        } else {
            live_agent(&own, &address, &mut socket).await?
        };
        let session = own
            .access
            .authenticate_mcp_client(&client.token, tern_server::own::mcp::now_ms())
            .map(|client| client.session_id);
        let pending = tokio::spawn(async move {
            invoke(
                &mut client,
                COMMENT,
                json!({"projectId":PROJECT,"key":"7","body":"Blocked"}),
                !external,
            )
            .await
        });
        tokio::time::timeout(PATIENCE, pause.requested.notified())
            .await
            .unwrap();
        match change {
            "credential" => own.turns.mcp.revoke_thread(THREAD),
            "session" => assert!(
                own.access
                    .revoke(&session.unwrap(), tern_server::own::mcp::now_ms())
                    .unwrap()
            ),
            "remote" => git(
                &base.path().join(PROJECT),
                &["remote", "set-url", "origin", &forge.url("acme/other.git")],
            )
            .unwrap(),
            _ => {
                let (sql, key) = match change {
                    "scope" => (
                        "UPDATE auth_sessions SET scopes = '[\"orchestration:operate\"]' WHERE session_id = ?1",
                        session.as_deref().unwrap(),
                    ),
                    "project" => (
                        "UPDATE projection_projects SET workspace_root = '/tmp/unbound-fixture' WHERE project_id = ?1",
                        PROJECT,
                    ),
                    "mode" => (
                        "UPDATE orchestration_v2_projection_threads SET interaction_mode = 'plan',
                         payload_json = json_set(payload_json, '$.interactionMode', 'plan') WHERE thread_id = ?1",
                        THREAD,
                    ),
                    "runtime" => (
                        "UPDATE orchestration_v2_projection_threads SET runtime_mode = 'auto',
                         payload_json = json_set(payload_json, '$.runtimeMode', 'auto') WHERE thread_id = ?1",
                        THREAD,
                    ),
                    _ => (
                        "UPDATE orchestration_v2_projection_threads SET archived_at = '2026-12-07T00:00:00Z',
                         payload_json = json_set(payload_json, '$.archivedAt', '2026-12-07T00:00:00Z') WHERE thread_id = ?1",
                        THREAD,
                    ),
                };
                own.db
                    .write::<_, rusqlite::Error>(|tx| tx.execute(sql, [key]))
                    .unwrap();
            }
        }
        pause.resume.notify_one();
        let response = pending.await??;
        assert_eq!(response["result"]["isError"], true, "{change}: {response}");
        assert_eq!(forge.counts()?.0, 1);
        assert_eq!(forge.rest.lock().unwrap().requests.len(), 1);
        assert!(writes(&forge)?.is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_or_ambiguous_mutations_never_retry_or_forward_credentials() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut owner = live_agent(&own, &address, &mut socket).await?;
    let redirect_target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forged_error = json!({"message":"fixture-error-with-sensitive-text"});
    let failures = [
        (
            WriteResponse::Status(StatusCode::FORBIDDEN, forged_error.clone()),
            "failed",
        ),
        (
            WriteResponse::Status(StatusCode::UNPROCESSABLE_ENTITY, forged_error.clone()),
            "failed",
        ),
        (
            WriteResponse::Status(StatusCode::TOO_MANY_REQUESTS, forged_error.clone()),
            "rate-limited",
        ),
        (
            WriteResponse::Status(StatusCode::BAD_GATEWAY, forged_error.clone()),
            "failed",
        ),
        (
            WriteResponse::Status(StatusCode::CREATED, Value::Null),
            "failed",
        ),
        (
            WriteResponse::Redirect(format!(
                "https://{}/capture",
                redirect_target.local_addr().unwrap()
            )),
            "unavailable",
        ),
    ];
    for (index, (response, reason)) in failures.into_iter().enumerate() {
        forge.rest.lock().unwrap().response = Some(response);
        let call = invoke(
            &mut owner,
            COMMENT,
            json!({"key":"7","body":"One attempt"}),
            true,
        )
        .await?;
        let error = refusal(&call)?;
        assert_eq!(error["reason"], reason, "{error}");
        assert_eq!(writes(&forge)?.len(), index + 1);
        assert!(
            !error
                .to_string()
                .contains("fixture-error-with-sensitive-text"),
            "{error}"
        );
        assert!(
            !error.to_string().contains("issue-fixture-token"),
            "{error}"
        );
        if [3, 4].contains(&index) {
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("before retrying")
            );
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(50), redirect_target.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn successful_http_status_still_requires_confirmation_of_the_requested_change() -> TestResult
{
    let base = tempfile::tempdir().unwrap();
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut client = live_agent(&own, &address, &mut socket).await?;

    forge.rest.lock().unwrap().response = Some(WriteResponse::Status(
        StatusCode::CREATED,
        json!({"number":8, "html_url":forge.url("acme/demo/issues/8"), "labels":[], "assignees":[]}),
    ));
    let created = client
        .invoke(CREATE, json!({"title":"One attempt","labels":["bug"]}), &[])
        .await?;
    let error = refusal(&created)?;
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("created issue #8")
    );
    assert_eq!(writes(&forge)?.len(), 1);

    forge.rest.lock().unwrap().response = Some(WriteResponse::Status(
        StatusCode::OK,
        json!({"number":7, "html_url":forge.url("acme/demo/issues/7"), "state":"closed", "state_reason":"completed"}),
    ));
    let state = client
        .invoke(STATE, json!({"key":"7","state":"Not planned"}), &[])
        .await?;
    assert!(
        refusal(&state)?["message"]
            .as_str()
            .unwrap()
            .contains("before retrying")
    );
    assert_eq!(writes(&forge)?.len(), 2);
    Ok(())
}
