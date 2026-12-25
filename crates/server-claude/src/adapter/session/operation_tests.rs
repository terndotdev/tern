//! The operations beside a thread's turns, on a scripted SDK: rollback and fork, an MCP
//! server's sign-in, and a title change on the running query.

use serde_json::{Value, json};
use tern_server_provider::AdapterError;

use super::tests::{Harness, harness};
use super::turn_tests::{prompt, success, turn_input, until_terminal};
use crate::pipe::fake::Sent;
use crate::pipe::{Control, HistoryCall};

/// A harness whose session ran one turn, its query still live.
async fn after_one_turn() -> Harness {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    harness.sdk.query(0).unwrap().emit(success("1")).unwrap();
    until_terminal(&mut harness.events).await;
    harness
}

fn provider_thread() -> Value {
    turn_input("a1", "")["providerThread"].clone()
}

fn turn(id: &str, ordinal: i64, native: &str) -> Value {
    json!({
        "id": id,
        "providerThreadId": "provider-thread-1",
        "ordinal": ordinal,
        "status": "completed",
        "nativeTurnRef": { "driver": "claudeAgent", "nativeId": native },
    })
}

fn tag(error: &AdapterError) -> Option<&str> {
    error.tag()
}

#[tokio::test]
async fn a_rollback_closes_the_query_and_pins_the_session_at_the_turn() {
    let harness = after_one_turn().await;
    let turns = json!([turn("t1", 1, "msg-1"), turn("t2", 2, "msg-2")]);
    let mut source = provider_thread();
    source["pendingBackgroundTasks"] =
        json!([{ "taskId": "build", "kind": "command", "awaited": true }]);
    let rolled = harness
        .session
        .rollback_thread(json!({
            "providerThread": source,
            "providerThreadTurns": turns,
            "target": { "type": "provider_turn", "providerTurn": turns[0], "appRunOrdinal": 1 },
        }))
        .await
        .unwrap();
    // Claude's session files stop changing before the next turn resumes them.
    assert!(
        harness
            .sdk
            .query(0)
            .unwrap()
            .sent()
            .unwrap()
            .contains(&Sent::Close { kill: false })
    );
    let thread = &rolled["providerThread"];
    assert_eq!(
        thread["nativeConversationHeadRef"],
        json!({ "driver": "claudeAgent", "nativeId": "msg-1", "strength": "weak" })
    );
    assert_eq!(thread["lastRunOrdinal"], 1);
    assert_eq!(thread["status"], "idle");
    assert_eq!(thread["pendingBackgroundTasks"], json!([]));
    assert_eq!(rolled["messages"], json!([]));
}

#[tokio::test]
async fn a_rollback_to_the_start_opens_a_new_session() {
    let harness = after_one_turn().await;
    let mut source = provider_thread();
    source["appThreadId"] = json!("thread-1");
    source["handoffIds"] = json!(["handoff-1"]);
    let rolled = harness
        .session
        .rollback_thread(json!({
            "providerThread": source,
            "providerThreadTurns": [],
            "target": { "type": "thread_start", "appRunOrdinal": 0 },
        }))
        .await
        .unwrap();
    let thread = &rolled["providerThread"];
    assert_ne!(thread["nativeThreadRef"]["nativeId"], "native-1");
    assert_eq!(thread["appThreadId"], "thread-1");
    assert_eq!(thread["handoffIds"], json!(["handoff-1"]));
}

#[tokio::test]
async fn a_running_turn_blocks_a_rollback_and_a_fork() {
    let harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let rollback = harness
        .session
        .rollback_thread(json!({
            "providerThread": provider_thread(),
            "target": { "type": "thread_start" },
        }))
        .await
        .unwrap_err();
    assert_eq!(tag(&rollback), Some("ProviderAdapterRollbackThreadError"));
    let fork = harness
        .session
        .fork_thread(json!({
            "sourceProviderThread": provider_thread(),
            "targetThreadId": "thread-2",
        }))
        .await
        .unwrap_err();
    assert_eq!(tag(&fork), Some("ProviderAdapterForkThreadError"));
    // Neither touched the running query.
    assert_eq!(harness.sdk.query(0).unwrap().sent().unwrap().len(), 1);
}

#[tokio::test]
async fn a_fork_copies_the_session_up_to_the_turn_into_a_new_one() {
    let harness = after_one_turn().await;
    harness
        .sdk
        .answer_history(Ok(
            json!({ "sessionId": "fork-1", "headMessageId": "head-1" }),
        ))
        .unwrap();
    let mut source = provider_thread();
    source["nativeMetadata"] = json!({ "claudeAttachmentBudget": { "pagesUsed": 3 } });
    let forked = harness
        .session
        .fork_thread(json!({
            "sourceProviderThread": source,
            "sourceProviderTurns": [turn("t1", 1, "msg-1"), turn("t2", 2, "msg-2")],
            "providerTurnId": "t1",
            "targetThreadId": "thread-2",
            "ownerNodeId": "node-7",
        }))
        .await
        .unwrap();
    let calls = harness.sdk.history_calls().unwrap();
    let (call, target) = calls.last().unwrap();
    assert_eq!(
        *call,
        HistoryCall::Fork {
            up_to_message_id: Some("msg-1".into())
        }
    );
    assert_eq!(target.session_id, "native-1");
    assert_eq!(forked["appThreadId"], "thread-2");
    assert_eq!(forked["nativeThreadRef"]["nativeId"], "fork-1");
    assert_eq!(forked["ownerNodeId"], "node-7");
    assert_eq!(
        forked["forkedFrom"],
        json!({ "providerThreadId": "provider-thread-1", "providerTurnId": "t1" })
    );
    assert_eq!(
        forked["nativeMetadata"],
        json!({ "forkHeadMessageId": "head-1", "claudeAttachmentBudget": { "pagesUsed": 3 } })
    );
}

#[tokio::test]
async fn an_mcp_sign_in_runs_on_the_live_query() {
    let harness = harness();
    // No query runs the thread yet.
    let stopped = harness
        .session
        .mcp_sign_in(json!({ "operation": "start", "providerThread": provider_thread(), "server": "linear" }))
        .await
        .unwrap_err();
    assert_eq!(tag(&stopped), Some("ProviderAdapterSessionStoppedError"));

    let harness = after_one_turn().await;
    harness
        .sdk
        .answer_control(
            "request",
            Ok(json!({ "requiresUserAction": true, "authUrl": "https://auth.example/start" })),
        )
        .unwrap();
    let started = harness
        .session
        .mcp_sign_in(json!({ "operation": "start", "providerThread": provider_thread(), "server": "linear" }))
        .await
        .unwrap();
    assert_eq!(started["authorizationUrl"], "https://auth.example/start");

    harness
        .sdk
        .answer_control(
            "mcpServerStatus",
            Ok(json!([{ "name": "linear", "status": "needs-auth" }])),
        )
        .unwrap();
    let refused = harness
        .session
        .mcp_sign_in(json!({
            "operation": "complete", "providerThread": provider_thread(), "server": "linear",
            "callbackUrl": "not an address",
        }))
        .await
        .unwrap_err();
    assert_eq!(tag(&refused), Some("ProviderMcpSignInError"));
    assert_eq!(
        refused.data().unwrap()["detail"],
        "That isn't an address. Paste the whole address from your browser."
    );

    harness
        .session
        .mcp_sign_in(json!({
            "operation": "complete", "providerThread": provider_thread(), "server": "linear",
            "callbackUrl": " localhost:3118/callback?code=1&state=2 ",
        }))
        .await
        .unwrap();
    let sent = harness.sdk.query(0).unwrap().sent().unwrap();
    // The pasted address reaches Claude whole, and the server reconnects after it.
    assert!(sent.contains(&Sent::Control(Control::Request(json!({
        "subtype": "mcp_oauth_callback_url",
        "serverName": "linear",
        "callbackUrl": "http://localhost:3118/callback?code=1&state=2",
    })))));
    assert_eq!(
        sent.last(),
        Some(&Sent::Control(Control::ReconnectMcpServer("linear".into())))
    );
}

#[tokio::test]
async fn a_renamed_thread_renames_its_session_once() {
    let harness = after_one_turn().await;
    let rename = json!({ "providerThread": provider_thread(), "title": "Ship the fix" });
    harness
        .session
        .apply_thread_title(rename.clone())
        .await
        .unwrap();
    harness.session.apply_thread_title(rename).await.unwrap();
    let renames: Vec<Sent> = harness
        .sdk
        .query(0)
        .unwrap()
        .sent()
        .unwrap()
        .into_iter()
        .filter(|sent| matches!(sent, Sent::Control(Control::Request(_))))
        .collect();
    assert_eq!(
        renames,
        [Sent::Control(Control::Request(json!({
            "subtype": "rename_session",
            "title": "Ship the fix",
            "source": "host",
        })))]
    );
}
