//! The preview browser tools end to end: an agent's MCP calls, and a fake tern app that follows
//! the request stream, reports its tabs and answers. No web view runs and no page loads.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

const THREAD: &str = "preview-thread";
const STREAM: u64 = 1;
/// The same in what the server sends.
const STREAM_ID: &str = "1";
/// The header of a PNG 1600 by 1200 pixels, in base64: all a tool reads of a picture.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAABkAAAASw";

/// The next request the fake app's stream sends, acknowledged.
pub(super) async fn next_request(app: &mut Socket) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), app.next())
            .await
            .expect("a request in time")
            .expect("the socket is open")
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            if message["_tag"] == "Chunk" && message["requestId"] == STREAM_ID {
                let ack = json!({ "_tag": "Ack", "requestId": STREAM_ID });
                app.send(Message::text(ack.to_string())).await.unwrap();
                return message["values"][0].clone();
            }
        }
    }
}

/// A fake app that has `thread` on screen.
pub(super) async fn follow(address: &str, thread: &str) -> TestResult<Socket> {
    let mut app = open(address).await?;
    start_stream(
        &mut app,
        STREAM,
        "previewAutomation.subscribeRequests",
        &json!({}),
    )
    .await?;
    assert_eq!(next_request(&mut app).await, json!({ "type": "ready" }));
    let report = json!({ "active": true, "threadId": thread, "tabs": [] });
    let reported = call(&mut app, 2, "previewAutomation.report", &report).await?;
    assert_eq!(reported["_tag"], "Success", "{reported}");
    Ok(app)
}

pub(super) async fn answer(app: &mut Socket, request: &Value, result: Value) -> TestResult {
    let answer = json!({ "requestId": request["requestId"], "result": result });
    let answered = call(app, 3, "previewAutomation.respond", &answer).await?;
    assert_eq!(answered["_tag"], "Success", "{answered}");
    Ok(())
}

pub(super) fn status(tab: &str) -> Value {
    json!({
        "available": true, "visible": true, "tabId": tab, "url": "http://localhost:5173/",
        "title": "App", "loading": false, "viewportSetting": { "_tag": "fill" },
        "colorScheme": "system",
        "tabs": [{ "tabId": tab, "url": "http://localhost:5173/", "title": "App", "visible": true }],
    })
}

/// The agent of `thread`'s first run, once it is under way.
pub(super) async fn running_agent(
    own: &Own,
    socket: &mut Socket,
    address: &str,
    thread: &str,
) -> TestResult<McpClient> {
    let mut changes = own.db.changes();
    dispatch(socket, replay::message(thread, 1)).await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        while own.shell.thread_shell(thread).unwrap()["activityRunStatus"] != "running" {
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    // The run's session took a credential of its own in place of any before.
    let (token, _) = own
        .turns
        .mcp
        .issue(thread, fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(address), &token);
    agent.open().await;
    Ok(agent)
}

/// Calls a tool while the fake app waits to carry it out.
pub(super) fn invoke(
    mut agent: McpClient,
    name: &'static str,
    arguments: Value,
) -> tokio::task::JoinHandle<(McpClient, Value)> {
    tokio::spawn(async move {
        let response = agent.invoke(name, arguments, &[]).await;
        (agent, response)
    })
}

pub(super) fn says(response: &Value) -> &str {
    assert_eq!(response["result"]["isError"], true, "{response}");
    response["result"]["content"][0]["text"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_drives_the_tabs_of_the_app_that_shows_its_thread() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-preview", "Preview").await?;
    dispatch(&mut socket, thread(THREAD, "p-preview", "Preview")).await?;
    let (token, _) = own
        .turns
        .mcp
        .issue(THREAD, fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address), &token);
    agent.open().await;

    // No app is connected: the failure says what to do.
    let alone = agent.invoke("preview_status", json!({}), &[]).await;
    assert!(says(&alone).contains("No tern app is connected"), "{alone}");

    let mut elsewhere = follow(&address, "another-thread").await?;
    let mut app = follow(&address, THREAD).await?;

    // Opening a page needs a run of the thread under way.
    let url = json!({ "url": "http://localhost:5173" });
    let idle = agent.invoke("preview_open", url.clone(), &[]).await;
    assert!(says(&idle).contains("no longer owns"), "{idle}");
    let agent = running_agent(&own, &mut socket, &address, THREAD).await?;

    // It goes to the app that shows the thread.
    let opening = invoke(agent, "preview_open", url);
    let request = next_request(&mut app).await;
    assert_eq!(request["threadId"], THREAD);
    assert_eq!(
        request["operation"],
        json!({
            "kind": "open", "show": true, "reuse": true,
            "address": { "type": "url", "url": "http://localhost:5173" },
        })
    );
    // An app the request did not go to cannot answer it.
    let forged = json!({ "requestId": request["requestId"], "result": status("forged") });
    let refused = call(&mut elsewhere, 3, "previewAutomation.respond", &forged).await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");
    answer(&mut app, &request, status("tab-1")).await?;
    let (agent, opened) = opening.await.unwrap();
    assert_eq!(success(&opened)["tabId"], "tab-1");

    // A saved snapshot is a file of the server's, and no picture unless asked for.
    let snapping = invoke(agent, "preview_snapshot", json!({ "save": true }));
    let request = next_request(&mut app).await;
    assert_eq!(
        request["operation"],
        json!({ "kind": "snapshot", "picture": "full" })
    );
    let page = json!({
        "tabId": "tab-1", "url": "http://localhost:5173/", "title": "App", "loading": false,
        "visibleText": "Hello", "accessibilityTree": "- button \"Go\" [ref=e1]",
        "screenshot": { "data": PNG, "width": 1600, "height": 1200 },
    });
    answer(&mut app, &request, page.clone()).await?;
    let (agent, snapped) = snapping.await.unwrap();
    let saved = success(&snapped);
    assert_eq!(saved["visibleText"], "Hello");
    assert_eq!(saved["screenshot"]["width"], 1600);
    let path = std::path::Path::new(saved["screenshotPath"].as_str().unwrap());
    assert!(path.starts_with(base.path()) && path.is_file(), "{path:?}");
    assert_eq!(snapped["result"]["content"].as_array().unwrap().len(), 1);

    // A picture that is none fails the call.
    let snapping = invoke(agent, "preview_snapshot", json!({ "includeImage": true }));
    let request = next_request(&mut app).await;
    let mut broken = page;
    broken["screenshot"]["data"] = json!("bm90IGEgcG5n");
    answer(&mut app, &request, broken).await?;
    let (agent, snapped) = snapping.await.unwrap();
    assert!(says(&snapped).contains("PNG"), "{snapped}");

    // A page of the agent's own goes to the app with its images in it. A thread without
    // full access has no file read for it.
    let image = base.path().join("p-preview/cat.png");
    std::fs::write(&image, b"GIF89a").unwrap();
    let html = format!("<img src='{}'><img src='/nowhere.png'>", image.display());
    let previewing = invoke(agent, "html_preview", json!({ "html": html, "width": 100 }));
    let request = next_request(&mut app).await;
    assert_eq!(
        request["operation"],
        json!({
            "kind": "render", "width": 240, "colorScheme": "dark",
            "html": "<img src='data:image/png;base64,R0lGODlh'><img src='/nowhere.png'>",
        })
    );
    let drawn = json!({
        "contentHeight": 5000, "capturedHeight": 4000,
        "consoleMessages": [{ "level": "error", "text": "Oops" }],
        "screenshot": { "data": PNG, "width": 1600, "height": 1200 },
    });
    answer(&mut app, &request, drawn).await?;
    let (mut agent, previewed) = previewing.await.unwrap();
    let said = success(&previewed);
    assert_eq!(said["contentHeight"], 5000);
    assert_eq!(said["missingImages"], json!(["/nowhere.png"]));
    assert_eq!(said["consoleMessages"][0]["text"], "Oops");
    assert_eq!(previewed["result"]["content"][1]["data"], PNG);
    let page = json!({ "path": base.path().join("page.html") });
    let denied = agent.invoke("html_preview", page, &[]).await;
    assert!(says(&denied).contains("full-access"), "{denied}");

    // A page to show is kept with its thread, its images in it. One that misses an image
    // is not.
    let kept = || {
        let dir = std::fs::read_dir(own.assets.attachments_dir());
        dir.map_or(0, Iterator::count)
    };
    let before = kept();
    let page = json!({ "html": html, "title": "Cat", "height": 5000 });
    let missed = agent.invoke("html_render", page, &[]).await;
    assert!(says(&missed).contains("/nowhere.png"), "{missed}");
    assert_eq!(kept(), before);
    let page = json!({
        "html": format!("<img src='{}'>", image.display()), "title": " Cat ", "height": 5000,
    });
    let rendered = agent.invoke("html_render", page, &[]).await;
    let shown = &success(&rendered)["htmlRender"];
    assert_eq!(
        (&shown["title"], &shown["height"]),
        (&json!("Cat"), &json!(2000))
    );
    let id = shown["attachmentId"].as_str().unwrap();
    let file = std::path::Path::new(own.assets.attachments_dir()).join(format!("{id}.html"));
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "<img src='data:image/png;base64,R0lGODlh'>"
    );

    // The app closes before it answers.
    let closing = invoke(agent, "tern_preview_close", json!({ "tabId": "tab-1" }));
    next_request(&mut app).await;
    drop(app);
    let (_, gone) = closing.await.unwrap();
    assert!(says(&gone).contains("disconnected"), "{gone}");

    // Clients outside tern's threads do not see the tools.
    let mut outside = read_only_client(&own, port(&address));
    outside.open().await;
    let hidden = outside.invoke("preview_status", json!({}), &[]).await;
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");
    Ok(())
}
