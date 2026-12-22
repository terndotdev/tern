//! A page in a thread's folder as the tern app on another computer gets it: a URL from
//! `assets.createUrl`, and the page and what it loads from the asset route, which takes no
//! session.

use serde_json::{Value, json};
use tern_server::own::access::{Client, Issue, SESSION_TTL_MS};

use crate::common::fake_provider;
use crate::common::*;
use crate::own_agent_tools::{dispatch, project, thread};

const THREAD: &str = "page-thread";
const CREATE_URL: &str = "assets.createUrl";

fn asked(path: &std::path::Path) -> Value {
    json!({ "resource": { "_tag": "workspace-file", "threadId": THREAD, "path": path } })
}

#[tokio::test]
async fn a_threads_page_loads_with_its_styles_and_images() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach(&own);
    let (port, _) = recorded_endpoint(&address)?;
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-page", "Page").await?;
    dispatch(&mut socket, thread(THREAD, "p-page", "Page")).await?;
    let site = base.path().join("p-page/my site");
    std::fs::create_dir_all(site.join("css"))?;
    let page = site.join("index.html");
    std::fs::write(
        &page,
        "<link rel=stylesheet href=css/a.css><img src=../a.svg>",
    )?;
    std::fs::write(site.join("css/a.css"), "p { color: red }")?;
    std::fs::write(base.path().join("p-page/a.svg"), "<svg/>")?;
    std::fs::write(base.path().join("private.html"), "secret")?;

    let made = call(&mut socket, 3, CREATE_URL, &asked(&page)).await?;
    assert_eq!(made["_tag"], "Success", "{made}");
    let url = made["value"]["relativeUrl"]
        .as_str()
        .ok_or("the page has no URL")?;
    let folder = url
        .strip_suffix("/my%20site/index.html")
        .ok_or_else(|| format!("{url} does not end with the page's path in its folder"))?;
    for (path, body) in [
        ("my%20site/index.html", "stylesheet"),
        ("my%20site/css/a.css", "color: red"),
        ("a.svg", "<svg/>"),
    ] {
        let (status, text) = http_get(port, &format!("{folder}/{path}"), &[]).await?;
        assert_eq!(status, 200, "{path}");
        assert!(text.contains(body), "{path}: {text}");
    }
    for path in ["../private.html", "%2e%2e/private.html", "nope.css"] {
        let (status, text) = http_get(port, &format!("{folder}/{path}"), &[]).await?;
        assert_eq!(status, 404, "{path}: {text}");
    }

    let outside = asked(&base.path().join("private.html"));
    let refused = call(&mut socket, 4, CREATE_URL, &outside).await?;
    let error = &refused["cause"][0]["error"];
    assert_eq!(
        error["_tag"], "AssetWorkspacePathValidationError",
        "{refused}"
    );

    // A session that may read the thread but no files.
    let issued = own
        .access
        .issue(
            &Issue {
                subject: "cli-issued-session",
                scopes: &["orchestration:read".to_owned()],
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &Client::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .map_err(|error| format!("issue a session without file reads: {error:?}"))?;
    let mut reader = connect(&format!("ws://127.0.0.1:{port}/ws"), &issued.token).await?;
    let refused = call(&mut reader, 1, CREATE_URL, &asked(&page)).await?;
    let error = &refused["cause"][0]["error"];
    assert_eq!(error["requiredPermission"], "filesystem:read", "{refused}");
    Ok(())
}
