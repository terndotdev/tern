//! The hooks the user writes in tern (`customHooks` in the server settings, tern's own), written
//! in each agent's own format in a folder only tern writes, `<userdata>/hooks`, which each driver
//! hands its sessions without touching the agent's own config folder:
//!
//! - Claude Code: `claude.json`, the `hooks` of the flag settings each query starts with, which
//!   Claude Code runs beside the hooks of the user's and the project's settings files.
//! - Codex: `codex.json`, the `hooks` each thread's config overrides carry, with the trust Codex
//!   asks of a hook (`hooks.state`): Codex runs a hook outside managed policy only once its hash
//!   is trusted, and the hooks of a thread's overrides are the session's, so tern trusts its own
//!   there instead of in the user's `config.toml`.
//! - Antigravity: `antigravity/.agents/hooks.json`, a workspace hooks file, in a folder each
//!   session gets as an additional directory, which agy reads beside its global hooks.
//!
//! Which drivers receive them, and for which events, is `tern_protocol::hooks::AGENTS`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tern_protocol::hooks::{CustomHook, HookEvent, agent};

/// The folder in the server's `userdata` that holds the hooks.
pub const FOLDER: &str = "hooks";
const CLAUDE_FILE: &str = "claude.json";
const CODEX_FILE: &str = "codex.json";
const ANTIGRAVITY_FOLDER: &str = "antigravity";

const CLAUDE: &str = "claudeAgent";
const CODEX: &str = "codex";
const ANTIGRAVITY: &str = "antigravity";

/// Where the server keeps the hooks, in its `userdata` folder `state_dir`.
pub fn root(state_dir: &Path) -> PathBuf {
    state_dir.join(FOLDER)
}

/// The folder an Antigravity session gets as an additional directory, whose `.agents/hooks.json`
/// agy reads as a workspace's.
pub fn antigravity_dir(root: &Path) -> PathBuf {
    root.join(ANTIGRAVITY_FOLDER)
}

fn antigravity_file(root: &Path) -> PathBuf {
    antigravity_dir(root).join(".agents").join("hooks.json")
}

/// The hooks of the settings' `customHooks`, by id. An entry that does not read as a hook is
/// skipped, as the settings would not have saved it.
pub fn parse(hooks: &Value) -> Vec<(String, CustomHook)> {
    hooks
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, hook)| Some((id.clone(), serde_json::from_value(hook.clone()).ok()?)))
        .collect()
}

/// The hooks `driver`'s agents run, in id order, with the agent's name for each one's event.
fn for_agent<'a>(
    hooks: &'a [(String, CustomHook)],
    driver: &str,
) -> Vec<(&'a str, &'a CustomHook, &'static str)> {
    let Some(agent) = agent(driver) else {
        return Vec::new();
    };
    hooks
        .iter()
        .filter(|(_, hook)| hook.applies_to(driver))
        .filter_map(|(id, hook)| Some((id.as_str(), hook, agent.event_name(hook.event)?)))
        .collect()
}

fn command(hook: &CustomHook) -> Value {
    json!({ "type": "command", "command": hook.command, "timeout": hook.timeout })
}

/// One matcher group of a single command, the shape Claude Code, Codex and Antigravity's tool
/// events share.
fn group(hook: &CustomHook) -> Value {
    let mut group = Map::new();
    if let Some(matcher) = &hook.matcher {
        group.insert("matcher".into(), json!(matcher));
    }
    group.insert("hooks".into(), json!([command(hook)]));
    Value::Object(group)
}

/// Claude Code's `hooks` setting for `hooks`, `None` when Claude runs none of them.
pub fn claude(hooks: &[(String, CustomHook)]) -> Option<Map<String, Value>> {
    let mut events: Map<String, Value> = Map::new();
    for (_, hook, event) in for_agent(hooks, CLAUDE) {
        push(&mut events, event, group(hook));
    }
    (!events.is_empty()).then_some(events)
}

/// Codex's `hooks` config for `hooks`, with each one trusted in `state`, `None` when Codex runs
/// none of them.
pub fn codex(hooks: &[(String, CustomHook)]) -> Option<Map<String, Value>> {
    let mut events: Map<String, Value> = Map::new();
    let mut state = Map::new();
    for (_, hook, event) in for_agent(hooks, CODEX) {
        let index = events
            .get(event)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let label = codex_event_label(hook.event);
        state.insert(
            format!("{CODEX_SESSION_SOURCE}:{label}:{index}:0"),
            json!({ "trusted_hash": codex_hash(label, hook) }),
        );
        push(&mut events, event, group(hook));
    }
    if events.is_empty() {
        return None;
    }
    events.insert("state".into(), Value::Object(state));
    Some(events)
}

/// Antigravity's `hooks.json` for `hooks`, one named entry per hook, `None` when it runs none of
/// them. Its tool events take matcher groups, and the others the commands themselves.
pub fn antigravity(hooks: &[(String, CustomHook)]) -> Option<Map<String, Value>> {
    let mut file = Map::new();
    for (id, hook, event) in for_agent(hooks, ANTIGRAVITY) {
        let handlers = if hook.event.takes_matcher() {
            group(hook)
        } else {
            command(hook)
        };
        file.insert(format!("tern-{id}"), json!({ event: [handlers] }));
    }
    (!file.is_empty()).then_some(file)
}

fn push(events: &mut Map<String, Value>, event: &str, group: Value) {
    if let Some(Value::Array(groups)) = events.get_mut(event) {
        groups.push(group);
    } else {
        events.insert(event.to_owned(), json!([group]));
    }
}

/// The source Codex keys a hook of a thread's config overrides by: its session-flags layer,
/// whose path it makes up against the root of the drive (`config_toml_source_path` in Codex's
/// hook discovery).
#[cfg(not(windows))]
const CODEX_SESSION_SOURCE: &str = "/<session-flags>/config.toml";
#[cfg(windows)]
const CODEX_SESSION_SOURCE: &str = r"C:\<session-flags>/config.toml";

/// Codex's key label for `event` (`hook_event_key_label`).
fn codex_event_label(event: HookEvent) -> &'static str {
    match event {
        HookEvent::BeforeTool => "pre_tool_use",
        HookEvent::AfterTool => "post_tool_use",
        HookEvent::UserPrompt => "user_prompt_submit",
        HookEvent::Stop => "stop",
        HookEvent::SessionStart => "session_start",
    }
}

/// The hash Codex trusts a command hook by (`hook_hash` in its hook discovery): the sha256 of the
/// JSON of the hook's normalized identity, its keys sorted, as Codex 0.177 writes it.
fn codex_hash(label: &str, hook: &CustomHook) -> String {
    // serde_json keeps insertion order here, so the keys go in sorted.
    let mut identity = Map::new();
    identity.insert("event_name".into(), json!(label));
    identity.insert(
        "hooks".into(),
        json!([{
            "async": false,
            "command": hook.command,
            "timeout": hook.timeout,
            "type": "command",
        }]),
    );
    if let Some(matcher) = &hook.matcher {
        identity.insert("matcher".into(), json!(matcher));
    }
    let digest = Sha256::digest(Value::Object(identity).to_string().as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

/// Writes `hooks`, the settings' `customHooks`, to `root` in each agent's format: a file is
/// rewritten only when it changed, through a temporary file and a rename, and removed when its
/// agent runs none of them.
pub fn write(root: &Path, hooks: &Value) -> io::Result<()> {
    let hooks = parse(hooks);
    write_file(root, &root.join(CLAUDE_FILE), claude(&hooks))?;
    write_file(root, &root.join(CODEX_FILE), codex(&hooks))?;
    write_file(root, &antigravity_file(root), antigravity(&hooks))
}

/// Writes `content` to `path` through a temporary file in `root`, so the folder an Antigravity
/// session gets never holds anything but its hooks file.
fn write_file(root: &Path, path: &Path, content: Option<Map<String, Value>>) -> io::Result<()> {
    let Some(content) = content else {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    let text = format!("{}\n", Value::Object(content));
    if fs::read_to_string(path).is_ok_and(|saved| saved == text) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap_or(root))?;
    // A whole file or none, for an agent reading it meanwhile.
    let partial = root.join(format!(
        ".{}.partial",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("hooks")
    ));
    fs::write(&partial, text)?;
    fs::rename(&partial, path)
}

fn read(path: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// The `hooks` setting a Claude query starts with, as `root` holds it.
pub fn read_claude(root: &Path) -> Option<Map<String, Value>> {
    read(&root.join(CLAUDE_FILE))
}

/// The `hooks` config a Codex thread starts with, as `root` holds it.
pub fn read_codex(root: &Path) -> Option<Map<String, Value>> {
    read(&root.join(CODEX_FILE))
}

/// The folder an Antigravity session gets, while it holds a hook: an additional directory shows
/// in the agent's prompt.
pub fn antigravity_session_dir(root: &Path) -> Option<PathBuf> {
    antigravity_file(root)
        .is_file()
        .then(|| antigravity_dir(root))
}

/// The hooks a hooks file lists, in the format Claude Code's and Codex's settings and
/// Antigravity's `hooks.json` share: by event, matcher groups each with commands. An
/// Antigravity file names each entry first, and holds its lifecycle commands without a group.
/// What does not read as a command is skipped.
pub fn listed(events: &Value) -> Vec<Value> {
    let mut hooks = Vec::new();
    for (event, groups) in events.as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            let matcher = group["matcher"]
                .as_str()
                .map(str::trim)
                .filter(|matcher| !matcher.is_empty() && *matcher != "*");
            let commands = match group.get("hooks") {
                Some(Value::Array(commands)) => commands.iter().collect(),
                _ => vec![group],
            };
            for command in commands {
                let Some(text) = command["command"].as_str().filter(|text| !text.is_empty()) else {
                    continue;
                };
                let mut hook = json!({ "event": event, "command": text });
                if let Some(matcher) = matcher {
                    hook["matcher"] = json!(matcher);
                }
                hooks.push(hook);
            }
        }
    }
    hooks
}

/// The hooks of an Antigravity `hooks.json`: each named entry holds events unless it is turned
/// off.
pub fn listed_antigravity(file: &Value) -> Vec<Value> {
    file.as_object()
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry["enabled"] != json!(false))
        .flat_map(|(_, entry)| {
            let mut events = entry.as_object().cloned().unwrap_or_default();
            events.shift_remove("enabled");
            listed(&Value::Object(events))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: HookEvent, matcher: Option<&str>, command: &str, agents: &[&str]) -> CustomHook {
        CustomHook {
            event,
            matcher: matcher.map(str::to_owned),
            command: command.to_owned(),
            timeout: 5,
            agents: agents.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    #[test]
    fn codex_trusts_the_hash_it_computes() {
        // Read from `hooks/list` of Codex 0.177.3 for the same hooks in its session flags.
        let bash = hook(
            HookEvent::BeforeTool,
            Some("^Bash$"),
            "echo hi >> /tmp/x",
            &[],
        );
        assert_eq!(
            codex_hash("pre_tool_use", &bash),
            "sha256:7d780b27f206b524b6347ce69ac9a98ff0ff55510829de835d285f7503f0dc76"
        );
        let start = hook(
            HookEvent::SessionStart,
            None,
            "echo start >> '/s/out.txt'",
            &[],
        );
        let config = codex(&[("a".into(), start.clone())]).unwrap();
        let key = format!("{CODEX_SESSION_SOURCE}:session_start:0:0");
        assert_eq!(
            config["state"][&key]["trusted_hash"],
            json!(codex_hash("session_start", &start))
        );
    }

    #[test]
    fn each_agent_gets_the_hooks_it_can_run_in_its_own_format() {
        let hooks = vec![
            (
                "a".to_owned(),
                hook(HookEvent::BeforeTool, Some("Bash"), "./check.sh", &[]),
            ),
            (
                "b".to_owned(),
                hook(HookEvent::UserPrompt, None, "./log.sh", &[]),
            ),
            (
                "c".to_owned(),
                hook(HookEvent::Stop, None, "./done.sh", &["antigravity"]),
            ),
            (
                "d".to_owned(),
                hook(HookEvent::BeforeTool, None, "./all.sh", &["codex"]),
            ),
        ];
        let check = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "./check.sh", "timeout": 5}]});
        assert_eq!(
            Value::Object(claude(&hooks).unwrap()),
            json!({
                "PreToolUse": [check],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "./log.sh", "timeout": 5}]}],
            })
        );
        let codex = codex(&hooks).unwrap();
        assert_eq!(codex["PreToolUse"].as_array().unwrap().len(), 2);
        let state = codex["state"].as_object().unwrap();
        let keys: Vec<&str> = state.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                format!("{CODEX_SESSION_SOURCE}:pre_tool_use:0:0"),
                format!("{CODEX_SESSION_SOURCE}:user_prompt_submit:0:0"),
                format!("{CODEX_SESSION_SOURCE}:pre_tool_use:1:0"),
            ]
        );
        // Antigravity has no prompt event, and its lifecycle events hold the command itself.
        assert_eq!(
            Value::Object(antigravity(&hooks).unwrap()),
            json!({
                "tern-a": {"PreToolUse": [check]},
                "tern-c": {"Stop": [{"type": "command", "command": "./done.sh", "timeout": 5}]},
            })
        );
    }

    #[test]
    fn codex_trusts_only_the_hooks_written_in_tern() {
        let hooks = vec![
            ("a".to_owned(), hook(HookEvent::Stop, None, "./a.sh", &[])),
            (
                "b".to_owned(),
                hook(HookEvent::Stop, None, "./b.sh", &["claudeAgent"]),
            ),
            (
                "c".to_owned(),
                hook(HookEvent::BeforeTool, Some("Bash"), "./c.sh", &["codex"]),
            ),
        ];
        let config = codex(&hooks).unwrap();
        let state = config["state"].as_object().unwrap();
        // One trust per hook Codex gets from tern, bound to that hook's own hash, so a hook of
        // the user's own layers, or another at the same place, is never trusted by it.
        assert_eq!(
            Value::Object(state.clone()),
            json!({
                format!("{CODEX_SESSION_SOURCE}:stop:0:0"):
                    {"trusted_hash": codex_hash("stop", &hooks[0].1)},
                format!("{CODEX_SESSION_SOURCE}:pre_tool_use:0:0"):
                    {"trusted_hash": codex_hash("pre_tool_use", &hooks[2].1)},
            })
        );
        let theirs = hook(HookEvent::Stop, None, "./theirs.sh", &[]);
        assert_ne!(codex_hash("stop", &theirs), codex_hash("stop", &hooks[0].1));
        assert!(
            state
                .keys()
                .all(|key| key.starts_with(CODEX_SESSION_SOURCE))
        );
    }

    #[test]
    fn the_antigravity_folder_holds_only_its_hooks_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = root(dir.path());
        let every = json!({"h": {"event": "stop", "command": "true", "timeout": 5}});
        write(&root, &every).unwrap();
        let folder = antigravity_session_dir(&root).unwrap();
        let mut files = Vec::new();
        let mut pending = vec![folder.clone()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.push(path.strip_prefix(&folder).unwrap().to_owned());
                }
            }
        }
        assert_eq!(files, [Path::new(".agents").join("hooks.json")]);
        // The other agents' files are beside the folder, not in it.
        assert!(root.join(CLAUDE_FILE).is_file() && root.join(CODEX_FILE).is_file());
    }

    #[test]
    fn the_files_follow_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = root(dir.path());
        let stop = json!({"h": {"event": "stop", "command": "true", "timeout": 5, "agents": ["claudeAgent"]}});
        write(&root, &stop).unwrap();
        assert!(read_claude(&root).is_some());
        assert!(read_codex(&root).is_none());
        assert_eq!(antigravity_session_dir(&root), None);
        write(&root, &json!({})).unwrap();
        assert!(read_claude(&root).is_none());
    }

    #[test]
    fn an_agents_own_hooks_list_by_event_and_command() {
        let settings = json!({
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "a"}, {"type": "prompt"}]}],
            "Stop": [{"matcher": "*", "hooks": [{"type": "command", "command": "b"}]}],
        });
        assert_eq!(
            listed(&settings),
            [
                json!({"event": "PreToolUse", "matcher": "Bash", "command": "a"}),
                json!({"event": "Stop", "command": "b"}),
            ]
        );
        let file = json!({
            "lint": {"PostToolUse": [{"matcher": "edit_file", "hooks": [{"command": "c"}]}],
                     "Stop": [{"type": "command", "command": "d"}]},
            "off": {"enabled": false, "Stop": [{"command": "e"}]},
        });
        assert_eq!(
            listed_antigravity(&file),
            [
                json!({"event": "PostToolUse", "matcher": "edit_file", "command": "c"}),
                json!({"event": "Stop", "command": "d"}),
            ]
        );
    }
}
