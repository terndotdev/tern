//! The hooks the user writes in tern, which a server hands to every agent
//! that runs hooks (`customHooks` in its settings, tern's own), and the hooks
//! an agent already runs from its own files.
//!
//! A hook is a command the agent runs at a point of its work: before or after
//! a tool, when the user sends a prompt, when a turn stops, or when a session
//! starts. Each agent names these points, and its tools, in its own way, so a
//! hook keeps tern's name for the point and the server writes it in each
//! agent's format. [`AGENTS`] says which points each agent has.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// The shortest time a hook may run, in seconds.
pub const TIMEOUT_MIN: u32 = 1;
/// The longest time a hook may run, in seconds: the longest every agent
/// takes, since Claude Code and Codex stop a hook after ten minutes by
/// default.
pub const TIMEOUT_MAX: u32 = 600;
/// The time a new hook may run, in seconds.
pub const TIMEOUT_DEFAULT: u32 = 60;
/// The longest command, in characters.
pub const COMMAND_MAX: usize = 10_000;
/// The longest tool matcher, in characters.
pub const MATCHER_MAX: usize = 1_000;
/// The longest id, in characters.
pub const ID_MAX: usize = 64;

/// The point of an agent's work a hook runs at, in the subset every agent
/// that runs hooks shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HookEvent {
    /// Before a tool runs, which the hook can refuse.
    BeforeTool,
    /// After a tool ran.
    AfterTool,
    /// When the user sends a prompt, before the agent reads it.
    UserPrompt,
    /// When the agent ends its turn.
    Stop,
    /// When a session starts.
    SessionStart,
}

impl HookEvent {
    /// Every event, in the order the form offers them.
    pub const ALL: [Self; 5] = [
        Self::BeforeTool,
        Self::AfterTool,
        Self::UserPrompt,
        Self::Stop,
        Self::SessionStart,
    ];

    /// The event's name in the settings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeTool => "beforeTool",
            Self::AfterTool => "afterTool",
            Self::UserPrompt => "userPrompt",
            Self::Stop => "stop",
            Self::SessionStart => "sessionStart",
        }
    }

    /// The event named `name` in the settings.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.as_str() == name)
    }

    /// Whether a hook of the event can name the tools it runs for. Every
    /// agent filters the tool events by tool name and only them by the same
    /// kind of matcher.
    pub fn takes_matcher(self) -> bool {
        matches!(self, Self::BeforeTool | Self::AfterTool)
    }
}

/// One hook the user wrote, under its id in [`custom_hooks`]'s map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomHook {
    pub event: HookEvent,
    /// A regular expression of the tool names it runs for, for a tool event.
    /// `None` runs it for every tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// The shell command the agent runs, on the server's machine.
    pub command: String,
    /// How long the command may run, in seconds.
    pub timeout: u32,
    /// The drivers of the agents it runs in, such as `claudeAgent`. Empty
    /// runs it in every agent that has its event.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

impl CustomHook {
    /// Whether the agents of `driver` run the hook: they have its event and
    /// it names them, or no agent.
    pub fn applies_to(&self, driver: &str) -> bool {
        agent(driver).is_some_and(|agent| agent.supports(self.event))
            && (self.agents.is_empty() || self.agents.iter().any(|name| name == driver))
    }

    /// The hook as the settings keep it, or why every agent it names cannot
    /// run it as written: the command and matcher trimmed, a matcher of every
    /// tool (`*` or nothing) left out, and each agent once. The server and the
    /// form check the same rules.
    pub fn normalized(&self) -> Result<Self, HookProblem> {
        let command = self.command.trim();
        if command.is_empty() {
            return Err(HookProblem::CommandEmpty);
        }
        if command.chars().count() > COMMAND_MAX {
            return Err(HookProblem::CommandTooLong);
        }
        if !(TIMEOUT_MIN..=TIMEOUT_MAX).contains(&self.timeout) {
            return Err(HookProblem::TimeoutOutOfRange);
        }
        let matcher = self
            .matcher
            .as_deref()
            .map(str::trim)
            .filter(|matcher| !matcher.is_empty() && *matcher != "*");
        if let Some(matcher) = matcher {
            if !self.event.takes_matcher() {
                return Err(HookProblem::MatcherNotForEvent);
            }
            if matcher.chars().count() > MATCHER_MAX {
                return Err(HookProblem::MatcherTooLong);
            }
            // Every agent reads the matcher as a regular expression, and
            // Claude Code a plain list of names too, which is one as well.
            if regex::Regex::new(matcher).is_err() {
                return Err(HookProblem::MatcherInvalid);
            }
        }
        let mut agents: Vec<String> = Vec::new();
        for name in &self.agents {
            let Some(known) = agent(name) else {
                return Err(HookProblem::AgentUnknown(name.clone()));
            };
            if !known.supports(self.event) {
                return Err(HookProblem::AgentLacksEvent(name.clone()));
            }
            if !agents.contains(name) {
                agents.push(name.clone());
            }
        }
        Ok(Self {
            event: self.event,
            matcher: matcher.map(str::to_owned),
            command: command.to_owned(),
            timeout: self.timeout,
            agents,
        })
    }
}

/// Why a hook cannot be saved. Its text is the server's, in English; the
/// form says each in the window's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookProblem {
    CommandEmpty,
    CommandTooLong,
    TimeoutOutOfRange,
    /// A matcher on an event that is not a tool's.
    MatcherNotForEvent,
    MatcherTooLong,
    /// Not a regular expression the agents can read.
    MatcherInvalid,
    /// The driver named runs no hooks tern writes.
    AgentUnknown(String),
    /// The driver named has no hook at the event.
    AgentLacksEvent(String),
}

impl fmt::Display for HookProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CommandEmpty => write!(f, "Enter the command the hook runs."),
            Self::CommandTooLong => write!(
                f,
                "The command is longer than {COMMAND_MAX} characters. Put it in a script and run that."
            ),
            Self::TimeoutOutOfRange => write!(
                f,
                "Set a timeout of {TIMEOUT_MIN} to {TIMEOUT_MAX} seconds, the range every agent runs."
            ),
            Self::MatcherNotForEvent => write!(
                f,
                "Only a hook before or after a tool takes a tool matcher. Clear it."
            ),
            Self::MatcherTooLong => write!(
                f,
                "The tool matcher is longer than {MATCHER_MAX} characters."
            ),
            Self::MatcherInvalid => write!(
                f,
                "The tool matcher is not a regular expression the agents can read. Name the tools with | between them, such as Bash|Edit."
            ),
            Self::AgentUnknown(name) => write!(f, "\"{name}\" does not run hooks tern writes."),
            Self::AgentLacksEvent(name) => write!(
                f,
                "{name} has no hook at this point. Choose another event, or leave {name} out."
            ),
        }
    }
}

/// Whether `id` can name a hook in the settings: 1 to [`ID_MAX`] ASCII
/// letters, digits, hyphens and underscores.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_MAX
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// The settings' `customHooks` after a `customHooks` patch, tern's own: each
/// entry replaces one hook whole and `null` removes it. Refuses, in the
/// server's words, a hook every agent it names cannot run.
pub fn apply_patch(current: &Value, patch: &Value) -> Result<Value, String> {
    let patch = patch.as_object().ok_or("Expected hooks by id.")?;
    let mut hooks = current.as_object().cloned().unwrap_or_default();
    for (id, entry) in patch {
        if entry.is_null() {
            hooks.shift_remove(id);
            continue;
        }
        if !valid_id(id) {
            return Err(format!(
                "\"{id}\" is not a valid hook id: use 1 to {ID_MAX} letters, digits, hyphens and underscores."
            ));
        }
        let hook: CustomHook = serde_json::from_value(entry.clone())
            .map_err(|error| format!("The hook \"{id}\" does not read as one: {error}."))?;
        let hook = hook.normalized().map_err(|problem| problem.to_string())?;
        let hook = serde_json::to_value(hook).map_err(|error| error.to_string())?;
        hooks.insert(id.clone(), hook);
    }
    Ok(Value::Object(hooks))
}

/// An agent that runs tern's hooks: its driver, its name for each event it
/// has, and the tool names its matchers compare with.
#[derive(Debug)]
pub struct HookAgent {
    pub driver: &'static str,
    events: &'static [(HookEvent, &'static str)],
    /// Its built-in tools, as a matcher names them. MCP tools add their own.
    pub tools: &'static [&'static str],
}

impl HookAgent {
    /// The agent's own name for `event`, `None` when it has no such point.
    pub fn event_name(&self, event: HookEvent) -> Option<&'static str> {
        self.events
            .iter()
            .find(|(own, _)| *own == event)
            .map(|(_, name)| *name)
    }

    pub fn supports(&self, event: HookEvent) -> bool {
        self.event_name(event).is_some()
    }
}

/// The agents that run tern's hooks, as their hook documentation says (Claude
/// Code's and Codex's `hooks`, Antigravity's `hooks.json`). Antigravity has
/// no point between a prompt and its first model call, only one before each
/// model call.
pub const AGENTS: [HookAgent; 3] = [
    HookAgent {
        driver: "claudeAgent",
        events: &[
            (HookEvent::BeforeTool, "PreToolUse"),
            (HookEvent::AfterTool, "PostToolUse"),
            (HookEvent::UserPrompt, "UserPromptSubmit"),
            (HookEvent::Stop, "Stop"),
            (HookEvent::SessionStart, "SessionStart"),
        ],
        tools: &[
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Glob",
            "Grep",
            "WebFetch",
            "WebSearch",
            "Agent",
        ],
    },
    HookAgent {
        driver: "codex",
        events: &[
            (HookEvent::BeforeTool, "PreToolUse"),
            (HookEvent::AfterTool, "PostToolUse"),
            (HookEvent::UserPrompt, "UserPromptSubmit"),
            (HookEvent::Stop, "Stop"),
            (HookEvent::SessionStart, "SessionStart"),
        ],
        tools: &["Bash", "apply_patch", "update_plan", "spawn_agent"],
    },
    HookAgent {
        driver: "antigravity",
        events: &[
            (HookEvent::BeforeTool, "PreToolUse"),
            (HookEvent::AfterTool, "PostToolUse"),
            (HookEvent::Stop, "Stop"),
            (HookEvent::SessionStart, "SessionStart"),
        ],
        tools: &[
            "run_command",
            "read_file",
            "write_file",
            "edit_file",
            "search_web",
            "call_mcp_tool",
            "invoke_subagent",
        ],
    },
];

/// The agent of `driver`, when it runs tern's hooks.
pub fn agent(driver: &str) -> Option<&'static HookAgent> {
    AGENTS.iter().find(|agent| agent.driver == driver)
}

/// A hook an agent runs from its own files, which tern lists but does not
/// change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHook {
    /// The agent's own name for the point it runs at, such as `PreToolUse`.
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub command: String,
}

/// The settings' `customHooks`. An entry tern cannot read is left out, so
/// one odd hook never hides the rest.
pub(crate) fn custom_hooks<'de, D>(input: D) -> Result<BTreeMap<String, CustomHook>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Option::<BTreeMap<String, Value>>::deserialize(input)?.unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter_map(|(id, entry)| Some((id, serde_json::from_value(entry).ok()?)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: HookEvent, agents: &[&str]) -> CustomHook {
        CustomHook {
            event,
            matcher: None,
            command: "true".into(),
            timeout: TIMEOUT_DEFAULT,
            agents: agents.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    fn entry(event: &str, command: &str) -> Value {
        serde_json::json!({"event": event, "command": command, "timeout": 30})
    }

    #[test]
    fn an_entry_replaces_its_hook_and_null_removes_it() {
        use serde_json::json;
        let current = json!({"keep": entry("stop", "a"), "old": entry("stop", "b")});
        let mut new = entry("beforeTool", "  ./check.sh \n");
        new["matcher"] = json!(" Bash|Edit ");
        new["agents"] = json!(["codex", "claudeAgent", "codex"]);
        let next = apply_patch(&current, &json!({"old": null, "new": new})).unwrap();
        assert_eq!(
            next,
            json!({
                "keep": current["keep"],
                "new": {"event": "beforeTool", "matcher": "Bash|Edit", "command": "./check.sh",
                        "timeout": 30, "agents": ["codex", "claudeAgent"]},
            })
        );
    }

    #[test]
    fn a_hook_every_agent_cannot_run_is_refused() {
        use serde_json::json;
        let refused = |change: fn(&mut Value)| {
            let mut hook = entry("beforeTool", "true");
            change(&mut hook);
            apply_patch(&json!({}), &json!({"h": hook})).is_err()
        };
        assert!(refused(|hook| hook["command"] = json!("  ")));
        assert!(refused(|hook| hook["event"] = json!("PreToolUse")));
        assert!(refused(|hook| hook["timeout"] = json!(0)));
        assert!(refused(|hook| hook["timeout"] = json!(601)));
        assert!(refused(|hook| hook["timeout"] = json!("30")));
        assert!(refused(|hook| hook["matcher"] = json!("Bash(")));
        assert!(refused(|hook| hook["agents"] = json!(["acpRegistry"])));
        assert!(!refused(|hook| hook["timeout"] = json!(600)));
        assert!(!refused(|hook| hook["matcher"] = json!("mcp__.*")));
    }

    #[test]
    fn the_event_must_be_one_every_named_agent_has() {
        let prompt = |agents: &[&str]| hook(HookEvent::UserPrompt, agents).normalized();
        assert!(prompt(&["claudeAgent", "codex"]).is_ok());
        assert_eq!(
            prompt(&["claudeAgent", "antigravity"]),
            Err(HookProblem::AgentLacksEvent("antigravity".into()))
        );
        // With no agent named, it runs in the agents that have the event.
        assert!(prompt(&[]).is_ok());
    }

    #[test]
    fn only_a_tool_event_takes_a_matcher() {
        let mut stop = hook(HookEvent::Stop, &[]);
        stop.matcher = Some("Bash".into());
        assert_eq!(stop.normalized(), Err(HookProblem::MatcherNotForEvent));
        // "*" and nothing both mean every tool.
        stop.matcher = Some(" * ".into());
        assert_eq!(stop.normalized().unwrap().matcher, None);
    }

    #[test]
    fn ids_are_plain_names() {
        for id in ["", "a b", "../x", "가", &"a".repeat(65)] {
            assert!(!valid_id(id), "{id}");
        }
        assert!(valid_id("hook-1_a"));
        // One saved by hand under such an id can still be removed.
        let current = serde_json::json!({"a b": entry("stop", "true")});
        assert_eq!(
            apply_patch(&current, &serde_json::json!({"a b": null})),
            Ok(serde_json::json!({}))
        );
    }

    #[test]
    fn a_hook_runs_in_the_agents_it_names_that_have_its_event() {
        let every = hook(HookEvent::BeforeTool, &[]);
        assert!(every.applies_to("claudeAgent"));
        assert!(every.applies_to("antigravity"));
        assert!(!every.applies_to("acpRegistry"));
        let prompt = hook(HookEvent::UserPrompt, &[]);
        assert!(prompt.applies_to("codex"));
        assert!(!prompt.applies_to("antigravity"));
        let codex = hook(HookEvent::Stop, &["codex"]);
        assert!(codex.applies_to("codex"));
        assert!(!codex.applies_to("claudeAgent"));
    }
}
