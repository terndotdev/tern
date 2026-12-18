use super::*;

#[test]
fn a_payload_reads_as_upstream_decodes_it() {
    let select = "provider.auth.selectAccount";
    assert!(decode(select, Some(json!({"instanceId":"work"}))).is_none());
    assert!(decode(select, Some(json!({"methodId":"chatgpt-profile:oaiapp_b"}))).is_none());
    assert!(decode(select, Some(json!({"instanceId":"work","methodId":"  "}))).is_none());
    assert_eq!(
        decode(
            select,
            Some(json!({"instanceId":"work","methodId":" chatgpt-profile:oaiapp_b "}))
        )
        .unwrap()["methodId"],
        "chatgpt-profile:oaiapp_b"
    );
    let start = decode(
        "provider.auth.start",
        Some(json!({ "instanceId": "  codex_work " })),
    )
    .unwrap();
    assert_eq!(start["instanceId"], "codex_work");
    let respond = decode(
        "provider.auth.respond",
        Some(
            json!({ "instanceId": "agy", "flowId": " f1 ", "interactionId": "i1",
                    "response": { "type": "credentials", "values": { "apiKey": "k" } } }),
        ),
    )
    .unwrap();
    assert_eq!(respond["flowId"], "f1");
    // A sign-in names its instance; an id is a letter then letters, digits, `_` or `-`.
    for (method, payload) in [
        ("provider.auth.logout", json!({})),
        ("provider.auth.logout", json!({ "instanceId": "1codex" })),
        ("provider.auth.logout", json!({ "instanceId": "co dex" })),
        ("provider.install.cancel", json!({ "instanceId": "codex" })),
        (
            "provider.auth.respond",
            json!({ "instanceId": "agy", "flowId": "f", "interactionId": "i" }),
        ),
        (
            "provider.auth.respond",
            json!({ "instanceId": "agy", "flowId": "f", "interactionId": "i",
                    "response": { "type": "browser", "action": "maybe" } }),
        ),
        (
            "provider.auth.respond",
            json!({ "instanceId": "agy", "flowId": "f", "interactionId": "i",
                    "response": { "type": "terminal", "data": "y", "size": { "cols": 0, "rows": 24 } } }),
        ),
        (
            "provider.auth.complete",
            json!({ "instanceId": "codex", "flowId": "f", "callbackUrl": "  " }),
        ),
        (
            "provider.auth.complete",
            json!({ "instanceId": "codex", "flowId": "f", "callbackUrl": "x".repeat(16_385) }),
        ),
        ("server.refreshProviders", json!({ "limitsOnly": "yes" })),
        ("server.refreshProviders", json!([])),
    ] {
        assert!(
            decode(method, Some(payload.clone())).is_none(),
            "{method} {payload}"
        );
    }
    assert!(decode("server.refreshProviders", None).is_none());
    // A refresh names no instance, and a hub's credit no instance either.
    assert!(decode("server.refreshProviders", Some(json!({}))).is_some());
    assert!(
        decode(
            "server.refreshProviders",
            Some(json!({ "omitProviders": null }))
        )
        .is_some()
    );
    assert!(
        decode(
            "provider.consumeResetCredit",
            Some(json!({ "sourceId": "hub", "accountId": "a", "creditId": "c" })),
        )
        .is_some()
    );
}

#[tokio::test]
async fn before_the_registry_starts_the_list_is_empty_and_setup_says_so() {
    let providers = Providers::new();
    let caller = Caller {
        auth_session_id: "session".into(),
        rpc_client_id: 1,
    };
    let refreshed = providers
        .call("server.refreshProviders", Some(json!({})), &caller)
        .await;
    assert!(matches!(refreshed, Answer::Exit(Ok(answer)) if answer == json!({ "providers": [] })));
    let install = providers
        .call(
            "provider.install.start",
            Some(json!({ "instanceId": "codex" })),
            &caller,
        )
        .await;
    let Answer::Exit(Err(error)) = install else {
        panic!("an install before the start fails");
    };
    assert_eq!(error["_tag"], "ProviderSetupError");
    assert_eq!(error["instanceId"], "codex");
    assert_eq!(error["operation"], "start");
    assert!(matches!(
        providers
            .call("provider.auth.logout", Some(json!({})), &caller)
            .await,
        Answer::Defect(_)
    ));
    assert_eq!(providers.current(), json!([]));
}
