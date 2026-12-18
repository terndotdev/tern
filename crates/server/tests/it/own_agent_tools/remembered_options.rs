//! Threads an agent starts without options take the ones the user last chose for the model.

use super::batch_creation::Fixture;
use super::*;

const MODEL: &str = "fixture-secondary";

fn effort(value: &str) -> Value {
    json!([{"id": "effort", "value": value}])
}

async fn choose(fixture: &Fixture, options: Value) -> TestResult {
    fixture
        .own
        .settings
        .update(&json!({"patch": {"setModelOptions": [
            {"instanceId": fake_provider::INSTANCE, "model": MODEL, "options": options},
        ]}}))
        .await
        .map_err(|error| format!("update fixture model options: {error:?}"))?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_started_without_options_take_the_ones_the_user_chose() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    fixture.bind_caller()?;
    fixture.providers[0]["models"][1]["capabilities"] = json!({"optionDescriptors": [
        {"id": "effort", "type": "select", "options": [{"id": "low"}, {"id": "medium"}]},
    ]});
    choose(&fixture, effort("medium")).await?;

    let launch = |options: Option<Value>| {
        let mut model = json!({"instanceId": fake_provider::INSTANCE, "model": MODEL});
        if let Some(options) = options {
            model["options"] = options;
        }
        json!({"title": "Launched", "modelSelection": model})
    };
    let launched = async |input: Value| {
        let reply = fixture.invoke("tern_thread_launch", input).await;
        let id = success(&reply)["threadId"].as_str().unwrap().to_owned();
        fixture.own.shell.thread_shell(&id).unwrap()["modelSelection"]["options"].clone()
    };
    assert_eq!(launched(launch(None)).await, effort("medium"));
    // Named options win, and an empty set asks for the model's defaults.
    assert_eq!(
        launched(launch(Some(json!({"effort": "low"})))).await,
        effort("low")
    );
    assert_eq!(launched(launch(Some(json!({})))).await, json!([]));

    let target = json!({"providerInstanceId": fake_provider::INSTANCE, "model": MODEL});
    let created = fixture
        .invoke("create_threads", json!({"threads": [{"target": target}]}))
        .await;
    let id = success(&created)["threads"][0]["threadId"]
        .as_str()
        .unwrap();
    assert_eq!(
        fixture.own.shell.thread_shell(id).unwrap()["modelSelection"]["options"],
        effort("medium")
    );
    let delegated = fixture
        .invoke(
            "delegate_task",
            json!({"task": "Synthetic task", "target": target}),
        )
        .await;
    assert_eq!(success(&delegated)["options"], effort("medium"));

    // A level the model no longer offers is left out instead of failing the launch.
    choose(&fixture, effort("max")).await?;
    let mut retried = launch(None);
    retried["clientRequestId"] = json!("stale");
    assert_eq!(launched(retried.clone()).await, Value::Null);
    // A retry keeps what the thread was launched with.
    choose(&fixture, effort("medium")).await?;
    assert_eq!(launched(retried).await, Value::Null);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_task_takes_them_only_for_threads_it_starts() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    let held = fake_provider::selection();
    assert!(held.get("options").is_none());
    fixture.providers[0]["models"] = json!([{"slug": held["model"], "capabilities": {
        "optionDescriptors": [{"id": "effort", "type": "select", "options": [{"id": "medium"}]}],
    }}]);
    let mut saved = held;
    saved["options"] = effort("medium");
    fixture
        .own
        .settings
        .update(&json!({"patch": {"setModelOptions": [saved]}}))
        .await
        .unwrap();
    for (bound, options) in [(false, effort("medium")), (true, Value::Null)] {
        let created = fixture
            .invoke(
                "schedule_task",
                json!({
                    "prompt": "Synthetic prompt", "enabled": false, "bindToCurrentThread": bound,
                    "schedule": {"type": "interval", "everyMs": 60_000},
                }),
            )
            .await;
        let id = &success(&created)["scheduledTaskId"];
        let tasks = fixture.own.scheduled_tasks.list().unwrap();
        let task = tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == *id)
            .unwrap();
        assert_eq!(task["modelSelection"]["options"], options);
    }
    Ok(())
}
