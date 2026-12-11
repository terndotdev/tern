use super::*;

#[test]
fn callback_requires_one_matching_state_and_the_original_loopback_route() {
    let authorization = Url::parse("https://example.test/authorize?redirect_uri=http%3A%2F%2F127.0.0.1%3A32112%2Fcallback&state=fixture").unwrap();
    let callback = Callback::from_authorization(&authorization).unwrap();
    assert!(
        callback
            .validate("http://127.0.0.1:32112/callback?code=fake&state=fixture")
            .is_some()
    );
    for invalid in [
        "http://127.0.0.1:32112/callback?code=fake&state=wrong",
        "http://127.0.0.1:32112/callback?code=fake&state=fixture&state=wrong",
        "http://127.0.0.1:32112/callback?state=fixture",
        "http://127.0.0.1:32112/callback?state=fixture&code=old&code=new",
        "http://127.0.0.1:32112/callback?state=fixture&code=fake&error=rejected",
        "http://127.0.0.1:32112/unrelated?state=fixture",
        "http://127.0.0.1:32113/callback?state=fixture",
        "http://example.test:32112/callback?state=fixture",
        "http://user@127.0.0.1:32112/callback?state=fixture",
    ] {
        assert!(callback.validate(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn refusing_a_non_loopback_redirect_requires_no_network() {
    let authorization = Url::parse("https://example.test/authorize?redirect_uri=https%3A%2F%2Fother.test%2Fcallback&state=fixture").unwrap();
    assert!(Callback::from_authorization(&authorization).is_none());
}

#[tokio::test]
async fn completes_the_callback_only_for_the_thread_owning_the_flow() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect = Url::parse(&format!(
        "http://{}/callback",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let flows = SignIns::default();
    let flow = Arc::new(Flow {
        owner: "own-session".into(),
        time: Instant::now(),
        callback: OnceLock::from(Callback {
            redirect: redirect.clone(),
            state: "fixture".into(),
        }),
        result: watch::channel(None).0,
    });
    flows.flows().insert("example".into(), flow);
    let pasted = format!("{redirect}?code=fixture&state=fixture");
    assert!(
        flows
            .complete("other-session", "example", &pasted)
            .await
            .is_err()
    );

    let fake = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        stream.read_line(&mut request).await.unwrap();
        assert_eq!(
            request,
            "GET /callback?code=fixture&state=fixture HTTP/1.1\r\n"
        );
        loop {
            request.clear();
            assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
            if request == "\r\n" {
                break;
            }
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        flows.completed(&json!({"name": "example", "success": true}));
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(flows.complete("own-session", "example", &pasted), fake)
    })
    .await
    .unwrap();
    assert!(result.is_ok());
    assert!(flows.flows().is_empty());
}

#[test]
fn notices_keep_the_sign_in_signal_without_saving_the_provider_error() {
    let mut notices = Notices::default();
    notices.update(&json!({
        "name": "example",
        "status": "failed",
        "error": "Run codex mcp login. Bearer fixture-token",
    }));
    assert_eq!(
        notices.pending,
        BTreeMap::from([("example".to_owned(), McpStartupFailure::SignIn)])
    );
    notices.update(&json!({"name":"example", "status":"ready"}));
    assert!(notices.pending.is_empty());
}

#[test]
fn a_missing_desktop_app_program_is_told_apart_and_shown_once_per_thread() {
    let mut notices = Notices::default();
    let mut turn = crate::turns::tests::turn();
    let now = jiff::Timestamp::from_second(1_782_622_441).unwrap();
    let missing = |name: &str| {
        json!({
            "name": name,
            "status": "failed",
            "error": "MCP startup failed: No such file or directory (os error 2)",
        })
    };
    for name in ["node_repl", "cua_repl", "computer-use", "mine"] {
        notices.update(&missing(name));
    }
    notices.update(&json!({"name": "other", "status": "failed", "error": "handshake closed"}));
    assert_eq!(
        notices.pending,
        BTreeMap::from([
            (
                "computer-use".to_owned(),
                McpStartupFailure::MissingDesktopApp
            ),
            ("cua_repl".to_owned(), McpStartupFailure::MissingDesktopApp),
            ("mine".to_owned(), McpStartupFailure::MissingProgram),
            ("node_repl".to_owned(), McpStartupFailure::MissingDesktopApp),
            ("other".to_owned(), McpStartupFailure::Other),
        ])
    );
    let messages: Vec<String> = notices
        .emit(&mut turn, now)
        .into_iter()
        .map(|event| {
            event.encode()["turnItem"]["message"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert!(messages[0].contains("ChatGPT desktop app"));
    assert!(messages[2].contains("couldn't find the program"));
    assert_eq!(messages[4], "MCP server other failed to start.");

    // The next turn starts the same servers again and they fail the same way: nothing new.
    notices.update(&missing("node_repl"));
    notices.update(&missing("mine"));
    assert!(notices.emit(&mut turn, now).is_empty());

    // A server that came back and broke again is reported again.
    notices.update(&json!({"name": "mine", "status": "ready"}));
    notices.update(&missing("mine"));
    assert_eq!(notices.emit(&mut turn, now).len(), 1);
}

#[test]
fn a_missing_program_inside_the_desktop_app_is_told_apart_by_its_path() {
    let failure = McpStartupFailure::classify(&json!({
        "name": "renamed",
        "status": "failed",
        "error": "spawn /Applications/ChatGPT.app/Contents/Resources/cua_node/bin/node ENOENT",
    }));
    assert_eq!(failure, McpStartupFailure::MissingDesktopApp);
}
