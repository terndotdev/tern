//! What a flavor changes in a turn's prompt and its end: the pull request linking its session
//! already carries, images and its own attachment blocks, the prompts' usage and the model the
//! agent ran, and the runtime events it watches.

use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp_core::flavor::{AttachmentPromptInput, Flavor};
use tern_server_acp_core::runtime::RuntimeEvent;
use tern_server_provider::adapter::{Operation, SessionRuntime};

use super::tests::{Harness, host, opened_on, opened_with, start, turn};
use crate::AcpHost;

#[derive(Default)]
struct Hooked {
    images: bool,
    own_attachments: bool,
    events: Mutex<Vec<String>>,
    /// The test's runtime runs on one thread, which holds the session's lock while it ends a
    /// turn; whether each model read ran there.
    model_reads_on_worker: Mutex<Vec<bool>>,
    worker: Option<ThreadId>,
}

impl Flavor for Hooked {
    fn session_carries_pull_request_linking(&self, initialize: &Value) -> bool {
        !initialize["_meta"]["systemPrompt"].is_null()
    }

    fn harness_name(&self) -> Option<&'static str> {
        Some("Agy")
    }

    fn supports_image_prompts(&self) -> bool {
        self.images
    }

    fn builds_attachment_prompt(&self) -> bool {
        self.own_attachments
    }

    fn build_attachment_prompt(
        &self,
        input: AttachmentPromptInput,
    ) -> BoxFuture<'static, Result<Vec<Value>, String>> {
        let ids: Vec<Value> = input
            .attachments
            .iter()
            .map(|attachment| attachment["id"].clone())
            .collect();
        let image = input.prompt_capabilities["image"].clone();
        Box::pin(async move {
            Ok(vec![
                json!({ "type": "resource", "ids": ids, "image": image }),
            ])
        })
    }

    fn reports_per_turn_prompt_usage(&self) -> bool {
        true
    }

    fn gemini_prompt_usage(&self) -> bool {
        true
    }

    fn executed_model(&self, session_id: &str) -> Option<String> {
        let on_worker = self.worker == Some(std::thread::current().id());
        self.model_reads_on_worker.lock().unwrap().push(on_worker);
        (session_id == "s1").then(|| "gemini-3-pro".to_owned())
    }

    fn reads_executed_model(&self) -> bool {
        true
    }

    fn on_session_event(&self, event: &RuntimeEvent, cwd: &str) {
        if let RuntimeEvent::Parsed(parsed) = event {
            self.events
                .lock()
                .unwrap()
                .push(format!("{parsed:?} in {cwd}"));
        }
    }
}

const INITIALIZE: fn() -> Value = || json!({ "protocolVersion": 1, "agentCapabilities": {} });

fn texts(prompt: &Value) -> Vec<String> {
    prompt["params"]["prompt"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn a_session_that_carries_pull_request_linking_leaves_it_out_of_turns() {
    let initialize = json!({
        "protocolVersion": 1,
        "agentCapabilities": {},
        "_meta": { "systemPrompt": { "append": true } },
    });
    let mut harness = opened_with("full-access", initialize, Arc::new(Hooked::default())).await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    let sent = texts(&prompt).join("\n");
    assert!(sent.contains("Agy"), "the runtime names the flavor's agent");
    assert!(!sent.contains("<pull_request_linking>"));

    let mut harness = opened_with("full-access", INITIALIZE(), Arc::new(Hooked::default())).await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    assert!(texts(&prompt).join("\n").contains("<pull_request_linking>"));
}

fn with_image(text: &str) -> Value {
    let mut input = turn(text, "full-access");
    input["message"]["attachments"] = json!([{
        "type": "image", "id": "img-1", "name": "shot.png", "mimeType": "image/png", "sizeBytes": 8,
    }]);
    input
}

fn host_with(path: &std::path::Path) -> Arc<AcpHost> {
    let path = path.display().to_string();
    let base = host();
    Arc::new(AcpHost {
        instance: base.instance.clone(),
        models: base.models.clone(),
        environment: base.environment.clone(),
        invocation: base.invocation.clone(),
        mcp: base.mcp.clone(),
        resolve_attachment_path: Arc::new(move |_| Some(path.clone())),
        silence_notice: base.silence_notice.clone(),
        drivers: Vec::new(),
    })
}

async fn prompt_for(harness: &mut Harness, input: Value) -> Value {
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .expect("the turn starts");
    harness.agent.expect("session/prompt").await.unwrap()
}

#[tokio::test]
async fn an_image_goes_to_an_agent_the_flavor_says_takes_it() {
    let path = std::env::temp_dir().join(format!("tern-acp-image-{}.png", std::process::id()));
    std::fs::write(&path, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let flavor = Hooked {
        images: true,
        ..Hooked::default()
    };
    let mut harness = opened_on(
        "full-access",
        INITIALIZE(),
        Arc::new(flavor),
        host_with(&path),
    )
    .await;
    let prompt = prompt_for(&mut harness, with_image("look")).await;
    std::fs::remove_file(&path).unwrap();
    let image = prompt["params"]["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "image")
        .cloned()
        .expect("an image block");
    assert_eq!(image["mimeType"], "image/png");
}

#[tokio::test]
async fn a_flavors_own_attachment_blocks_replace_the_images() {
    let flavor = Hooked {
        own_attachments: true,
        ..Hooked::default()
    };
    let initialize = json!({
        "protocolVersion": 1,
        "agentCapabilities": { "promptCapabilities": { "image": true } },
    });
    let mut harness = opened_with("full-access", initialize, Arc::new(flavor)).await;
    let prompt = prompt_for(&mut harness, with_image("  look  ")).await;
    let blocks = prompt["params"]["prompt"].as_array().unwrap();
    let text = blocks[0]["text"].as_str().unwrap();
    assert!(text.contains("look"));
    assert_eq!(text, text.trim());
    let own = blocks
        .iter()
        .find(|block| block["type"] == "resource")
        .expect("the flavor's block");
    assert_eq!(own["ids"], json!(["img-1"]));
    assert_eq!(own["image"], true);
    assert!(!blocks.iter().any(|block| block["type"] == "image"));
}

#[tokio::test]
async fn the_turn_reports_its_prompts_usage_and_the_model_that_ran() {
    let flavor = Arc::new(Hooked {
        worker: Some(std::thread::current().id()),
        ..Hooked::default()
    });
    let mut harness = opened_with("full-access", INITIALIZE(), flavor.clone()).await;
    let (prompt, _) = start(&mut harness, "hi", "full-access").await;
    harness
        .agent
        .answer(
            &prompt,
            json!({
                "stopReason": "end_turn",
                "usage": {
                    "totalTokens": 30, "inputTokens": 10, "outputTokens": 20, "cachedReadTokens": 5,
                },
            }),
        )
        .await
        .unwrap();
    let settled = loop {
        let event = harness.next("provider_turn.updated").await;
        if event["providerTurn"]["status"] != "running" {
            break event["providerTurn"].clone();
        }
    };
    assert_eq!(settled["model"], "gemini-3-pro");
    let usage = &settled["turnTokenUsage"];
    assert_eq!(usage["usageStatus"], "complete");
    assert_eq!(usage["inputTokens"], 15);
    assert_eq!(usage["cachedInputTokens"], 5);
    assert_eq!(usage["models"], json!(["gemini-3-pro"]));
    // The read is disk work, so it ran off the async worker before the turn's end took the lock.
    assert_eq!(*flavor.model_reads_on_worker.lock().unwrap(), [false]);
}

#[tokio::test]
async fn the_flavor_sees_the_agents_events_with_the_sessions_folder() {
    let flavor = Arc::new(Hooked::default());
    let mut harness = opened_with("full-access", INITIALIZE(), flavor.clone()).await;
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{ "name": "goal", "description": "Set a goal" }],
            }),
        )
        .await
        .unwrap();
    while flavor.events.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    let seen = flavor.events.lock().unwrap().join("\n");
    assert!(seen.contains("AvailableCommandsUpdated"));
    assert!(seen.ends_with("in /work"));
}
