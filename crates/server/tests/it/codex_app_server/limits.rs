//! A Codex turn its usage limit stops, through own mode: the thread's shell, which the sidebar
//! and the recovery read, says it is limited and when the limit resets.

use super::*;

const CODEX_THREAD: &str = "codex-replay-thread";
const CODEX_TURN: &str = "codex-replay-turn";
const RESET: i64 = 4_070_908_800;
const RESET_AT: &str = "2099-01-01T00:00:00.000Z";

/// How the limit's reset reaches tern.
#[derive(Clone, Copy, Debug)]
enum Case {
    /// Codex notified the account's limits before the turn failed.
    Notified,
    /// The run's first request was refused, so tern asks for the limits.
    Asked,
    /// A proxy strips the limits, and only Codex's text names the reset.
    Told,
    /// Codex refuses the turn itself.
    Refused,
}

pub(super) async fn run() -> TestResult {
    let node = node()?;
    let (_scratch, scratch) = scratch()?;
    let bridge_home = scratch.join("bridge-home");
    fs::create_dir(&bridge_home)?;
    for case in [Case::Notified, Case::Asked, Case::Told, Case::Refused] {
        let scratch = scratch.join(format!("{case:?}"));
        let workspace = scratch.join("workspace");
        fs::create_dir_all(&workspace)?;
        let transcript = scratch.join("limit-replay.json");
        fs::write(&transcript, limited(case)?.to_string())?;
        let replay = Replay::setup_with(
            &scratch,
            "own",
            &node,
            &workspace,
            transcript.to_str().ok_or("invalid replay path")?,
        )?;
        let (own, address) = start_own_with(&replay.base, scratch_tools(&bridge_home)).await?;
        let mut command = source_bridge(&node)?
            .env("HOME", &bridge_home)
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin",
                    node.parent().ok_or("missing Node directory")?.display()
                ),
            )
            .env("TMPDIR", &scratch)
            .env("npm_config_offline", "true");
        command.clear_env = true;
        own.attach_bridge(command);
        replay.run(&address, own.db.path(), &workspace).await?;
        check(&address, case).await?;
    }
    Ok(())
}

/// The replay of a turn that answers, with its answer replaced by the limit.
fn limited(case: Case) -> TestResult<Value> {
    let mut transcript: Value =
        serde_json::from_str(include_str!("../../fixtures/codex-turn-replay.json"))?;
    let entries = transcript["entries"]
        .as_array_mut()
        .ok_or("missing replay entries")?;
    let inbound = |frame: Value| json!({ "type": "emit_inbound", "frame": frame });
    let error = json!({
        "message": match case {
            Case::Told => "You’ve hit your usage limit. Try again at Jan 1st, 2099 12:00 AM.",
            _ => "You’ve hit your usage limit.",
        },
        "codexErrorInfo": "usageLimitExceeded",
        "additionalDetails": null,
    });
    let limits = json!({ "rateLimits": {
        "limitId": "codex",
        "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": RESET },
    }});
    if let Case::Refused = case {
        let start = entries
            .iter()
            .rposition(|entry| entry["label"] == "turn/start")
            .ok_or("missing turn/start")?;
        entries.truncate(start);
        entries.push(inbound(json!({ "id": 3, "error": {
            "code": -32603, "message": error["message"],
            "data": { "codexErrorInfo": "usageLimitExceeded" },
        }})));
    } else {
        let answer = entries
            .iter()
            .position(|entry| entry["frame"]["params"]["item"]["type"] == "agentMessage")
            .ok_or("missing agent message")?;
        entries.truncate(answer);
        if let Case::Notified = case {
            entries.push(inbound(
                json!({ "method": "account/rateLimits/updated", "params": limits }),
            ));
        }
        entries.extend([
            inbound(json!({ "method": "error", "params": {
                "threadId": CODEX_THREAD, "turnId": CODEX_TURN, "willRetry": false, "error": error,
            }})),
            inbound(json!({ "method": "turn/completed", "params": {
                "threadId": CODEX_THREAD,
                "turn": { "id": CODEX_TURN, "status": "failed", "error": error },
            }})),
        ]);
    }
    if let Case::Asked | Case::Refused = case {
        entries.extend([
            json!({ "type": "expect_outbound", "label": "ask when the limit resets",
                "frame": { "id": 4, "method": "account/rateLimits/read" } }),
            inbound(json!({ "id": 4, "result": limits })),
        ]);
    }
    Ok(transcript)
}

async fn check(address: &str, case: Case) -> TestResult {
    let mut socket = open(address).await?;
    start_stream(&mut socket, 1, "orchestration.subscribeShell", &json!({})).await?;
    let mut streamed = Streamed::default();
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "snapshot"),
        Duration::from_secs(10),
    )
    .await?;
    let shell = &streamed.items[0]["snapshot"]["threads"][0];
    assert_eq!(shell["lastErrorClass"], "usage_limit", "{case:?}: {shell}");
    let reset_at = shell["usageLimitResetAt"].as_str().unwrap_or_default();
    if let Case::Told = case {
        // Codex tells its local time without seconds, so the reset is the minute after.
        let reset: jiff::Timestamp = reset_at.parse()?;
        let told = jiff::civil::date(2099, 1, 1)
            .at(0, 1, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::system())?;
        assert_eq!(reset, told.timestamp());
    } else {
        assert_eq!(reset_at, RESET_AT, "{case:?}: {shell}");
    }
    Ok(())
}
