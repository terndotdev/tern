use super::*;

#[tokio::test]
async fn handles_the_same_wire_messages_as_the_helper() {
    let request = Request::new(
        "codex-personal".into(),
        "environment".into(),
        "1".repeat(64),
    )
    .unwrap();
    let mut wire = Vec::new();
    request.write(&mut wire).await.unwrap();
    let decoded = Request::read(wire.as_slice()).await.unwrap();
    assert_eq!(decoded.instance_id(), "codex-personal");
    assert_eq!(decoded.environment_id(), "environment");
    assert_eq!(decoded.profile_key(), "1".repeat(64));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&wire).unwrap()["version"],
        1,
    );

    let mut wire = Vec::new();
    let fake = Token::new("fixture-token".into()).unwrap();
    fake.write(&mut wire).await.unwrap();
    assert_eq!(wire, b"{\"token\":\"fixture-token\"}\n");
    assert_eq!(
        Token::read(wire.as_slice()).await.unwrap().expose(),
        "fixture-token"
    );
}

#[tokio::test]
async fn rejects_incomplete_oversized_and_unexpected_requests() {
    for invalid in [
        br#"{"version":1}"#.to_vec(),
        vec![b'x'; REQUEST_BYTES],
        format!(
            "{{\"version\":2,\"instanceId\":\"codex\",\"environmentId\":\"local\",\"profileKey\":\"{}\"}}\n",
            "0".repeat(64)
        )
        .into_bytes(),
        format!(
            "{{\"version\":1,\"instanceId\":\"codex\",\"environmentId\":\"local\",\"profileKey\":\"{}\",\"extra\":true}}\n",
            "0".repeat(64)
        )
        .into_bytes(),
    ] {
        assert!(Request::read(invalid.as_slice()).await.is_err());
    }
    assert!(Request::new("../codex".into(), "local".into(), "0".repeat(64)).is_err());
    assert!(Request::new("codex".into(), "local".into(), "X".repeat(64)).is_err());
}

#[tokio::test]
async fn rejects_trailing_data_and_errors_without_disclosing_tokens() {
    for invalid in [
        b"{\"token\":\"fixture-token\"}\nextra".as_slice(),
        b"{\"token\":\"fixture-token\\n\"}\n".as_slice(),
        b"{\"token\":\"fixture-token\",\"log\":\"fixture-token\"}\n".as_slice(),
    ] {
        let Err(error) = Token::read(invalid).await else {
            panic!("invalid frame accepted");
        };
        assert!(!error.to_string().contains("fixture-token"));
    }
}

#[test]
fn launch_arguments_keep_the_helper_paths_inside_toml_strings() {
    use std::path::Path;

    let (server, endpoint, in_toml) = if cfg!(windows) {
        (
            r"C:\some folder\tern-server.exe",
            r"\\.\pipe\tern-token-1",
            [
                r#"command="C:\\some folder\\tern-server.exe""#,
                r#"args=["__managed-chatgpt-token","\\\\.\\pipe\\tern-token-1","codex","local","#,
            ],
        )
    } else {
        (
            r#"/some folder/tern"server"#,
            "/another folder/s",
            [
                r#"command="/some folder/tern\"server""#,
                r#"args=["__managed-chatgpt-token","/another folder/s","codex","local","#,
            ],
        )
    };
    let request = Request::new("codex".into(), "local".into(), "1".repeat(64)).unwrap();
    let argv = app_server_args(Path::new(server), Path::new(endpoint), &request).unwrap();
    assert_eq!(argv[0], "app-server");
    assert_eq!(argv[4], r#"model_provider="openai_token_sharing""#);
    let settings = &argv[6];
    for part in in_toml {
        assert!(settings.contains(part), "{part} in {settings}");
    }
    assert!(settings.contains("timeout_ms=80000"));
    assert!(app_server_args(Path::new("relative"), Path::new(endpoint), &request).is_err());
}
