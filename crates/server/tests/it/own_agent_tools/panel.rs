//! `tern_panel_open` end to end: how an agent finds it, what a fake tern app is asked, and what
//! is refused before the app hears of it. Opening the tabs is the app's own tests'.
use super::preview::{answer, follow, invoke, next_request, running_agent, says, status};
use super::*;

const THREAD: &str = "panel-thread";
const TOOL: &str = "tern_panel_open";

#[tokio::test(flavor = "multi_thread")]
async fn one_tool_opens_every_tab_of_the_panel() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-panel", "Panel").await?;
    let folder = base.path().join("p-panel");
    std::fs::create_dir(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/a.rs"), "one").unwrap();
    std::fs::write(base.path().join("secret.txt"), "secret").unwrap();
    dispatch(&mut socket, thread(THREAD, "p-panel", "Panel")).await?;
    let (token, _) = own
        .turns
        .mcp
        .issue(THREAD, fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address)?, &token);
    agent.open().await?;

    // A search for any of its tabs, in the words a user has for them, finds it.
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    for query in [
        "right panel",
        "side panel",
        "sidebar",
        "open file",
        "file",
        "explorer",
        "file tree",
        "search",
        "source control",
        "git",
        "diff",
        "changes",
        "pull request",
        "device",
        "simulator",
        "docker",
        "terminal",
        "side chat",
        "preview",
        "browser",
        "mac app",
        TOOL,
    ] {
        let found = agent
            .invoke("tool_search", json!({ "query": query }), &proxy)
            .await?;
        let tools = success(&found)["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == TOOL), "{query}");
    }

    // It changes what the user sees, so it needs a run under way.
    let changes = json!({ "tab": "changes" });
    let idle = agent.invoke(TOOL, changes.clone(), &[]).await?;
    assert!(says(&idle)?.contains("no longer owns"), "{idle}");
    let mut agent = running_agent(&own, &mut socket, &address, THREAD).await?;
    let alone = agent.invoke(TOOL, changes.clone(), &[]).await?;
    assert!(
        says(&alone)?.contains("No tern app is connected"),
        "{alone}"
    );

    let unknown = agent.invoke(TOOL, json!({ "tab": "music" }), &[]).await?;
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let misplaced = json!({ "tab": "changes", "path": "src/a.rs" });
    let misplaced = agent.invoke(TOOL, misplaced, &[]).await?;
    assert!(says(&misplaced)?.contains("path goes with"), "{misplaced}");

    let mut app = follow(&address, THREAD).await?;
    for path in [
        "../secret.txt".to_owned(),
        base.path().join("secret.txt").display().to_string(),
    ] {
        let outside = json!({ "tab": "file", "path": path });
        let outside = agent.invoke(TOOL, outside, &[]).await?;
        assert!(says(&outside)?.contains("not a file in this"), "{outside}");
    }

    // The first thing the app hears of is the tab that may open.
    let opening = invoke(agent, TOOL, changes);
    let request = next_request(&mut app).await?;
    assert_eq!(request["threadId"], THREAD);
    assert_eq!(
        request["operation"],
        json!({ "kind": "openPanel", "panel": { "tab": "changes" } })
    );
    answer(&mut app, &request, json!({ "visible": true })).await?;
    let (agent, opened) = opening.await??;
    assert_eq!(
        success(&opened),
        &json!({ "tab": "changes", "visible": true })
    );

    // A file goes by its path from the thread's folder.
    let file = json!({ "tab": "file", "path": folder.join("src/a.rs"), "line": 3 });
    let opening = invoke(agent, TOOL, file);
    let request = next_request(&mut app).await?;
    assert_eq!(
        request["operation"]["panel"],
        json!({ "tab": "file", "path": "src/a.rs", "line": 3 })
    );
    answer(&mut app, &request, json!({ "visible": false })).await?;
    let (agent, opened) = opening.await??;
    assert_eq!(
        success(&opened),
        &json!({ "tab": "file", "visible": false, "path": "src/a.rs" })
    );

    // The app's word on a screen that stays where the user put it reaches the agent.
    let opening = invoke(agent, TOOL, json!({ "tab": "device" }));
    let request = next_request(&mut app).await?;
    let apart = json!({ "visible": true, "note": "It shows over the conversation." });
    answer(&mut app, &request, apart).await?;
    let (agent, opened) = opening.await??;
    assert_eq!(success(&opened)["note"], "It shows over the conversation.");

    // A browser tab opens as `preview_open` opens it.
    let page = json!({ "tab": "preview", "url": "http://localhost:5173" });
    let opening = invoke(agent, TOOL, page);
    let request = next_request(&mut app).await?;
    assert_eq!(request["operation"]["kind"], "open");
    answer(&mut app, &request, status("tab-1")).await?;
    let (_, opened) = opening.await??;
    assert_eq!(success(&opened)["tab"], "preview");
    assert_eq!(success(&opened)["tabId"], "tab-1");

    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let hidden = outside
        .invoke(TOOL, json!({ "tab": "docker" }), &[])
        .await?;
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");
    Ok(())
}
