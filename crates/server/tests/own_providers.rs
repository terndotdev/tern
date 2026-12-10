//! The provider RPCs own mode's registry answers (`own/providers.rs`, step 18o), against
//! upstream's: the provider list, `server.refreshProviders` (every instance, one, `limitsOnly`
//! and `refreshModels`), `server.reportClientActivity`, and the failures and streams of
//! `provider.auth.*` and `provider.install.*`.
//!
//! The instances are a fake Claude (`fixtures/fake-claude.mjs`), a fake Codex app-server
//! (`fixtures/fake-codex.mjs`, on a transcript of its handshake alone), and the dev Replay agent
//! as a local ACP agent, beside the defaults both servers add, whose CLIs are not on the path.
//! Each side runs the same script on its own scratch copies, and every answer must match once
//! the allowed differences are taken out:
//!
//! - "T3 Code" reads "tern" in tern's texts.
//! - tern leaves out `versionAdvisory` (it reads no published versions to advise on), and the
//!   `latestVersionStatus` upstream rates from it.
//! - tern lists no row of the drivers it dropped (Cursor, Grok, Fx, Kiro, Muse, OpenCode, Pi;
//!   `docs/bridge-to-rust.md`, "Decided"), where upstream adds a disabled default row for each.
//! - The texts tern's drivers reworded ([`REWORDED`]).
//! - A defect compares as a defect: upstream's spell out the schema a payload failed, own
//!   mode's name the method, as in the other harnesses.
//!
//! No sign-in or installation runs to its end: both would reach the network (a provider's
//! sign-in page, npm and GitHub), so the script covers what they answer before that. The local
//! ACP agent's sign-in and sign-out are not in the script: tern keeps the `acpRegistry` driver
//! only for the dev Replay agent, and its registry ports no ACP sign-in (`docs/bridge-to-rust.md`,
//! "Decided").
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   cargo test -p tern-server --test own_providers -- --ignored differential --nocapture
//! ```

mod harness;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own;

use harness::*;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// Texts tern's drivers word differently from upstream's, upstream's first.
const REWORDED: &[(&str, &str)] = &[];

/// The drivers tern keeps. Upstream adds a default row for each of the others, which tern
/// dropped.
const KEPT_DRIVERS: [&str; 4] = ["codex", "claudeAgent", "antigravity", "acpRegistry"];

/// A side's files: its fake CLIs, their homes and what they log.
struct Side {
    files: PathBuf,
    settings: Value,
}

fn script_file(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// The fake CLIs and settings of `side`, in its own folder under `scratch`.
fn side(scratch: &Path, side: &str, node: &Path, checkout: &Path) -> Side {
    let files = scratch.join(format!("{side}-files"));
    let claude_home = files.join("claude-home");
    let codex_home = files.join("codex-home");
    std::fs::create_dir_all(&claude_home).unwrap();
    std::fs::create_dir_all(&codex_home).unwrap();
    let usage = files.join("claude-usage.json");
    std::fs::write(&usage, json!({ "fiveHour": 25 }).to_string()).unwrap();
    let claude = files.join("claude");
    script_file(
        &claude,
        &format!(
            "FAKE_CLAUDE_LOG={} FAKE_CLAUDE_USAGE={} exec {} {} \"$@\"",
            quoted(&files.join("claude.jsonl")),
            quoted(&usage),
            quoted(node),
            quoted(&Path::new(FIXTURES).join("fake-claude.mjs")),
        ),
    );
    // Codex's checks start an app-server, which answers the handshake and its housekeeping.
    let transcript = files.join("codex-handshake.json");
    std::fs::write(
        &transcript,
        json!({
            "provider": "codex", "protocol": "codex.app-server", "version": "0.159.0",
            "scenario": "a status check",
            "entries": [
                { "type": "expect_outbound", "label": "initialize",
                  "frame": { "id": 1, "method": "initialize" } },
                { "type": "emit_inbound", "label": "initialize",
                  "frame": { "id": 1, "result": {
                      "userAgent": "codex-cli/0.159.0", "codexHome": "$CODEX_HOME",
                      "platformFamily": "unix", "platformOs": "macos" } } },
                { "type": "expect_outbound", "label": "initialized",
                  "frame": { "method": "initialized" } },
            ],
        })
        .to_string(),
    )
    .unwrap();
    let codex = files.join("codex");
    script_file(
        &codex,
        &format!(
            "exec {} {} {} {} {} \"$@\"",
            quoted(node),
            quoted(&Path::new(FIXTURES).join("fake-codex.mjs")),
            quoted(&transcript),
            quoted(&files),
            quoted(&files.join("codex.jsonl")),
        ),
    );
    let mut settings = replay::settings(node, checkout);
    settings["providerInstances"]["claudeFake"] = json!({
        "displayName": "Claude (fake)",
        "driver": "claudeAgent",
        "config": { "binaryPath": claude, "homePath": claude_home },
    });
    settings["providerInstances"]["codexFake"] = json!({
        "displayName": "Codex (fake)",
        "driver": "codex",
        "config": { "binaryPath": codex, "homePath": codex_home },
    });
    Side { files, settings }
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
fn bridge_command(node: &Path, checkout: &Path, scratch: &Path, path: &str) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

/// One step of the script: its name, method and payload.
struct Step {
    name: &'static str,
    method: &'static str,
    payload: Value,
    /// Read as a stream: its first item, or how it ended.
    stream: bool,
}

fn steps() -> Vec<Step> {
    let call = |name, method, payload| Step {
        name,
        method,
        payload,
        stream: false,
    };
    let stream = |name, method, payload| Step {
        name,
        method,
        payload,
        stream: true,
    };
    let activity = json!({
        "clientId": "harness", "clientKind": "desktop-renderer", "visible": true,
        "focused": true, "recentlyInteracted": true,
        "scopes": [{ "type": "provider-status", "instanceId": "claudeFake" }],
        "observedAt": "2026-12-10T00:00:00.000Z",
    });
    vec![
        call(
            "refresh every instance",
            "server.refreshProviders",
            json!({}),
        ),
        call(
            "refresh one instance",
            "server.refreshProviders",
            json!({ "instanceId": "claudeFake" }),
        ),
        call(
            "refresh one instance's usage",
            "server.refreshProviders",
            json!({ "instanceId": "claudeFake", "limitsOnly": true }),
        ),
        call(
            "refresh every instance's usage",
            "server.refreshProviders",
            json!({ "limitsOnly": true }),
        ),
        call(
            "refresh Codex's models",
            "server.refreshProviders",
            json!({ "instanceId": "codexFake", "refreshModels": true }),
        ),
        call(
            "refresh the local agent",
            "server.refreshProviders",
            json!({ "instanceId": "devReplay" }),
        ),
        call(
            "refresh an instance that is not there",
            "server.refreshProviders",
            json!({ "instanceId": "nowhere" }),
        ),
        call(
            "refresh without the list",
            "server.refreshProviders",
            json!({ "omitProviders": true }),
        ),
        call(
            "refresh with a flag that is not a boolean",
            "server.refreshProviders",
            json!({ "limitsOnly": "yes" }),
        ),
        call(
            "refresh with a null flag",
            "server.refreshProviders",
            json!({ "omitProviders": null }),
        ),
        call(
            "refresh with a null instance",
            "server.refreshProviders",
            json!({ "instanceId": null, "omitProviders": true }),
        ),
        call(
            "refresh with a catalog flag that is not a boolean",
            "server.refreshProviders",
            json!({ "machineCatalog": 1 }),
        ),
        call("report activity", "server.reportClientActivity", activity),
        call(
            "report activity without a client",
            "server.reportClientActivity",
            json!({ "clientKind": "web" }),
        ),
        call(
            "sign in to an instance that is not there",
            "provider.auth.start",
            json!({ "instanceId": "nowhere" }),
        ),
        call(
            "sign out of Claude",
            "provider.auth.logout",
            json!({ "instanceId": "claudeFake" }),
        ),
        call(
            "answer a sign-in that is not there",
            "provider.auth.respond",
            json!({ "instanceId": "claudeFake", "flowId": "flow", "interactionId": "i",
                    "response": { "type": "browser", "action": "decline" } }),
        ),
        call(
            "answer a sign-in with what is not an answer",
            "provider.auth.respond",
            json!({ "instanceId": "claudeFake", "flowId": "flow", "interactionId": "i",
                    "response": { "type": "browser", "action": "maybe" } }),
        ),
        call(
            "cancel a sign-in that is not there",
            "provider.auth.cancel",
            json!({ "instanceId": "claudeFake", "flowId": "flow" }),
        ),
        call(
            "remove a sign-in method that is not there",
            "provider.auth.removeMethod",
            json!({ "instanceId": "claudeFake", "methodId": "nothing" }),
        ),
        call(
            "sign in without an instance",
            "provider.auth.start",
            json!({}),
        ),
        stream(
            "follow a sign-in that is not there",
            "provider.auth.subscribe",
            json!({ "instanceId": "claudeFake", "flowId": "flow" }),
        ),
        stream(
            "follow Codex's installation",
            "provider.install.subscribe",
            json!({ "instanceId": "codexFake" }),
        ),
        stream(
            "follow Claude's installation",
            "provider.install.subscribe",
            json!({ "instanceId": "claudeFake" }),
        ),
        call(
            "install a provider tern cannot install",
            "provider.install.start",
            json!({ "instanceId": "claudeFake" }),
        ),
        call(
            "cancel an installation that is not running",
            "provider.install.cancel",
            json!({ "instanceId": "codexFake", "operationId": "nothing" }),
        ),
        call(
            "remove an installation that is not there",
            "provider.install.remove",
            json!({ "instanceId": "codexFake" }),
        ),
        call(
            "install an instance that is not there",
            "provider.install.start",
            json!({ "instanceId": "nowhere" }),
        ),
        call(
            "redeem a reset credit Claude does not bank",
            "provider.consumeResetCredit",
            json!({ "instanceId": "claudeFake" }),
        ),
        call(
            "redeem a credit of a usage source",
            "provider.consumeResetCredit",
            json!({ "sourceId": "hub", "accountId": "a", "creditId": "c" }),
        ),
    ]
}

/// What `step` answered: a call's exit, or a stream's first item or its end.
async fn run(socket: &mut Socket, id: u64, step: &Step) -> Value {
    if !step.stream {
        return call(socket, id, step.method, &step.payload).await;
    }
    start_stream(socket, id, step.method, &step.payload).await;
    let mut streamed = Streamed::default();
    collect(
        socket,
        id,
        &mut streamed,
        |items| !items.is_empty(),
        std::time::Duration::from_secs(20),
    )
    .await;
    match (streamed.items.first(), streamed.exit) {
        (Some(item), _) => json!({ "first": item }),
        (None, Some(exit)) => json!({ "exit": exit }),
        (None, None) => json!("nothing within 20 s"),
    }
}

/// The provider list the config stream opens with.
async fn listed(address: &str) -> Value {
    let mut socket = open(address).await;
    start_stream(&mut socket, 1, "subscribeServerConfig", &json!({})).await;
    let mut streamed = Streamed::default();
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["type"] == "snapshot"),
        std::time::Duration::from_secs(20),
    )
    .await;
    streamed
        .items
        .iter()
        .find(|item| item["type"] == "snapshot")
        .map_or(Value::Null, |item| item["config"]["providers"].clone())
}

/// Every answer of the script, in order, after the list a client opens with.
async fn script(address: &str) -> Vec<(String, Value)> {
    let mut socket = open(address).await;
    let mut answers = Vec::new();
    for (index, step) in steps().iter().enumerate() {
        let answer = run(&mut socket, 10 + index as u64, step).await;
        answers.push((step.name.to_owned(), answer));
    }
    answers.push(("the list after".to_owned(), listed(address).await));
    answers
}

static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z").expect("the pattern compiles")
});

/// An answer with what may differ taken out: the side's folders, times, a defect's wording,
/// "T3 Code" and the reworded texts, `versionAdvisory` and what upstream rates from it, and
/// the rows of the drivers tern dropped.
fn comparable(answer: &Value, files: &Path, home: &Path, base: &Path) -> Value {
    let mut answer = answer.clone();
    strip(&mut answer, "versionAdvisory");
    strip(&mut answer, "latestVersionStatus");
    let rows = if answer.is_array() {
        Some(&mut answer)
    } else {
        answer.pointer_mut("/value/providers")
    };
    if let Some(Value::Array(rows)) = rows {
        rows.retain(|row| KEPT_DRIVERS.contains(&row["driver"].as_str().unwrap_or_default()));
    }
    if let Some(causes) = answer.get_mut("cause").and_then(Value::as_array_mut) {
        for cause in causes {
            if cause["defect"].is_string() {
                cause["defect"] = json!("<defect>");
            }
        }
    }
    // The home first: upstream's sits beside its base, whose path it starts with.
    let mut text = answer
        .to_string()
        .replace(&*files.to_string_lossy(), "<files>")
        .replace(&*home.to_string_lossy(), "<home>")
        .replace(&*base.to_string_lossy(), "<base>")
        .replace("T3 Code", "tern");
    for (theirs, ours) in REWORDED {
        text = text.replace(theirs, ours);
    }
    let text = TIME.replace_all(&text, "<time>");
    serde_json::from_str(&text).unwrap()
}

fn strip(value: &mut Value, key: &str) {
    match value {
        Value::Object(object) => {
            object.shift_remove(key);
            object.values_mut().for_each(|value| strip(value, key));
        }
        Value::Array(items) => items.iter_mut().for_each(|value| strip(value, key)),
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    // Node alone, not the folder it is installed in: a version manager's folder holds the CLIs
    // installed with it (a real `codex`, for one), which the default instances would find.
    let node_bin = scratch.join("node-bin");
    std::fs::create_dir_all(&node_bin).unwrap();
    std::os::unix::fs::symlink(&node, node_bin.join("node")).unwrap();
    let path = format!("{}:/usr/bin:/bin", node_bin.display());
    // Upstream adds its login shell's path to its own, and a macOS login shell adds what
    // `/etc/paths.d` lists, Homebrew's folder among them. This shell runs the capture without a
    // login, so the path stays the one above.
    let login_shell = scratch.join("login-shell/sh");
    std::fs::create_dir_all(login_shell.parent().unwrap()).unwrap();
    script_file(&login_shell, "exec /bin/sh -c \"$2\"");

    let upstream_side = side(&scratch, "upstream", &node, &checkout);
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        upstream_side.settings.to_string(),
    )
    .unwrap();
    let upstream = start_upstream_with(
        &checkout,
        &node,
        &scratch,
        &[
            ("PATH", path.clone()),
            ("SHELL", login_shell.display().to_string()),
            ("npm_config_offline", "true".to_owned()),
        ],
    );
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let upstream_answers = script(&upstream_address).await;

    let own_side = side(&scratch, "own", &node, &checkout);
    let own_base = scratch.join("own");
    std::fs::create_dir_all(own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        own_side.settings.to_string(),
    )
    .unwrap();
    let (own, own_address) =
        start_own_with(&own_base, scratch_tools(&scratch.join("bridge-home"))).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch, &path));
    let own_answers = script(&own_address).await;

    let upstream_home = scratch.join("upstream-home");
    let mut differences = Vec::new();
    for ((name, upstream_answer), (_, own_answer)) in upstream_answers.iter().zip(&own_answers) {
        let theirs = comparable(
            upstream_answer,
            &upstream_side.files,
            &upstream_home,
            &upstream.base_dir,
        );
        let ours = comparable(
            own_answer,
            &own_side.files,
            &scratch.join("bridge-home"),
            &own_base,
        );
        if theirs != ours {
            differences.push(format!("{name}:\n  upstream {theirs}\n  own mode {ours}"));
        }
    }
    eprintln!(
        "{} answers, {} differences",
        upstream_answers.len(),
        differences.len()
    );
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
