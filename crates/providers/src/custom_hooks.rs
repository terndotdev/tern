//! The hooks the user writes in tern (`customHooks` in a server's settings): a hook as the
//! settings' form edits it, the settings patch that saves it, and the agents that run them.
//!
//! The rules are the server's (`tern_protocol::hooks`), checked here with the same code so the
//! form says what is wrong before the server refuses it.

use std::collections::BTreeMap;

use tern_protocol::hooks::{
    CustomHook, HookAgent, HookEvent, HookProblem, TIMEOUT_DEFAULT, agent, valid_id,
};
use tern_protocol::server::ServerProvider;

/// Whether the server hands `provider` the hooks written in tern, as its snapshot says.
pub fn receives(provider: &ServerProvider) -> bool {
    provider.receives_custom_hooks == Some(true)
}

/// An agent the form offers: its driver, the name it shows, and what it runs.
#[derive(Debug, Clone)]
pub struct Choice {
    pub driver: String,
    pub name: String,
    pub agent: &'static HookAgent,
}

/// The agents of `providers` that run tern's hooks, one per driver, in the server's order. Each
/// is named by its default instance, which carries the agent's own name, else by its first.
pub fn choices(providers: &[ServerProvider]) -> Vec<Choice> {
    let mut choices: Vec<Choice> = Vec::new();
    for provider in providers.iter().filter(|provider| receives(provider)) {
        let Some(driver) = provider.driver.as_deref() else {
            continue;
        };
        let Some(agent) = agent(driver) else {
            continue;
        };
        let name = provider
            .display_name
            .clone()
            .unwrap_or_else(|| provider.instance_id.clone());
        match choices.iter_mut().find(|choice| choice.driver == driver) {
            Some(choice) if provider.instance_id == driver => choice.name = name,
            Some(_) => {}
            None => choices.push(Choice {
                driver: driver.to_owned(),
                name,
                agent,
            }),
        }
    }
    choices
}

/// What keeps a draft from being saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The timeout is not a whole number of seconds.
    TimeoutNotNumber,
    /// No agent is chosen, or none of them has the event.
    NoAgent,
    Hook(HookProblem),
}

/// A hook as the form edits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub event: HookEvent,
    pub matcher: String,
    pub command: String,
    pub timeout: String,
    /// The drivers chosen. Every agent that has the event, when it holds them all.
    pub agents: Vec<String>,
}

impl Draft {
    /// A new hook, for every agent in `choices`.
    pub fn new(choices: &[Choice]) -> Self {
        Self {
            event: HookEvent::BeforeTool,
            matcher: String::new(),
            command: String::new(),
            timeout: TIMEOUT_DEFAULT.to_string(),
            agents: choices.iter().map(|choice| choice.driver.clone()).collect(),
        }
    }

    /// `hook`, to edit. One that names no agent has every agent in `choices` chosen.
    pub fn from_saved(hook: &CustomHook, choices: &[Choice]) -> Self {
        let agents = if hook.agents.is_empty() {
            choices.iter().map(|choice| choice.driver.clone()).collect()
        } else {
            hook.agents.clone()
        };
        Self {
            event: hook.event,
            matcher: hook.matcher.clone().unwrap_or_default(),
            command: hook.command.clone(),
            timeout: hook.timeout.to_string(),
            agents,
        }
    }

    /// The agents in `choices` the draft runs in: chosen, and with its event.
    pub fn runs_in<'a>(&self, choices: &'a [Choice]) -> Vec<&'a Choice> {
        choices
            .iter()
            .filter(|choice| self.agents.contains(&choice.driver))
            .filter(|choice| choice.agent.supports(self.event))
            .collect()
    }

    /// The hook the draft saves. With every agent of `choices` that has its event chosen, it
    /// names none, so an agent the server adds later runs it too; an agent chosen without the
    /// event is left out.
    pub fn hook(&self, choices: &[Choice]) -> Result<CustomHook, Problem> {
        let timeout = self
            .timeout
            .trim()
            .parse::<u32>()
            .map_err(|_| Problem::TimeoutNotNumber)?;
        let runs_in = self.runs_in(choices);
        if runs_in.is_empty() {
            return Err(Problem::NoAgent);
        }
        let every = choices
            .iter()
            .filter(|choice| choice.agent.supports(self.event))
            .count();
        let agents = if runs_in.len() == every {
            Vec::new()
        } else {
            runs_in.iter().map(|choice| choice.driver.clone()).collect()
        };
        let hook = CustomHook {
            event: self.event,
            // The form hides the matcher for the other events, so what it held stays out.
            matcher: self.event.takes_matcher().then(|| self.matcher.clone()),
            command: self.command.clone(),
            timeout,
            agents,
        };
        hook.normalized().map_err(Problem::Hook)
    }

    /// The patch that saves the draft as the hook `editing`, or as a new one when `None`, whose
    /// id is made from `stamp` (such as the time) and not one of `saved`.
    pub fn patch(
        &self,
        editing: Option<&str>,
        saved: &BTreeMap<String, CustomHook>,
        choices: &[Choice],
        stamp: u64,
    ) -> Result<BTreeMap<String, Option<CustomHook>>, Problem> {
        let hook = self.hook(choices)?;
        let id = match editing {
            Some(id) => id.to_owned(),
            None => new_id(saved, stamp),
        };
        Ok(BTreeMap::from([(id, Some(hook))]))
    }
}

/// An id for a new hook, from `stamp`, that `saved` does not hold.
pub fn new_id(saved: &BTreeMap<String, CustomHook>, stamp: u64) -> String {
    (0..)
        .map(|suffix| match suffix {
            0 => format!("hook-{stamp}"),
            n => format!("hook-{stamp}-{n}"),
        })
        .find(|id| valid_id(id) && !saved.contains_key(id))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn provider(id: &str, driver: &str, name: &str, receives: bool) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": id, "driver": driver, "displayName": name, "enabled": true,
            "installed": true, "status": "ready", "models": [],
            "receivesCustomHooks": receives,
        }))
        .unwrap()
    }

    fn all() -> Vec<Choice> {
        choices(&[
            provider("claude-work", "claudeAgent", "Work", true),
            provider("claudeAgent", "claudeAgent", "Claude", true),
            provider("codex", "codex", "Codex", true),
            provider("antigravity", "antigravity", "Antigravity", true),
            provider("registry", "acpRegistry", "Other", false),
        ])
    }

    #[test]
    fn each_agent_that_runs_hooks_is_offered_once_by_its_own_name() {
        let names: Vec<(String, String)> = all()
            .into_iter()
            .map(|choice| (choice.driver, choice.name))
            .collect();
        assert_eq!(
            names,
            [
                ("claudeAgent".into(), "Claude".into()),
                ("codex".into(), "Codex".into()),
                ("antigravity".into(), "Antigravity".into()),
            ]
        );
    }

    #[test]
    fn a_hook_for_every_agent_with_its_event_names_none() {
        let choices = all();
        let mut draft = Draft::new(&choices);
        draft.command = " ./check.sh ".into();
        draft.matcher = "Bash".into();
        let hook = draft.hook(&choices).unwrap();
        assert!(hook.agents.is_empty());
        assert_eq!(hook.command, "./check.sh");
        // Antigravity has no prompt event, so the others are every agent that has it.
        draft.event = HookEvent::UserPrompt;
        assert!(draft.hook(&choices).unwrap().agents.is_empty());
        draft.agents = vec!["codex".into(), "antigravity".into()];
        assert_eq!(draft.hook(&choices).unwrap().agents, ["codex"]);
        draft.agents = vec!["antigravity".into()];
        assert_eq!(draft.hook(&choices), Err(Problem::NoAgent));
    }

    #[test]
    fn the_form_refuses_what_the_server_refuses() {
        let choices = all();
        let mut draft = Draft::new(&choices);
        draft.command = "true".into();
        draft.timeout = "a minute".into();
        assert_eq!(draft.hook(&choices), Err(Problem::TimeoutNotNumber));
        draft.timeout = "601".into();
        assert_eq!(
            draft.hook(&choices),
            Err(Problem::Hook(HookProblem::TimeoutOutOfRange))
        );
        draft.timeout = "30".into();
        draft.matcher = "Bash(".into();
        assert_eq!(
            draft.hook(&choices),
            Err(Problem::Hook(HookProblem::MatcherInvalid))
        );
    }

    #[test]
    fn editing_keeps_the_id_and_a_new_hook_gets_a_free_one() {
        let choices = all();
        let mut draft = Draft::new(&choices);
        draft.command = "true".into();
        let saved = BTreeMap::from([("hook-7".to_owned(), draft.hook(&choices).unwrap())]);
        let edited = draft.patch(Some("hook-7"), &saved, &choices, 9).unwrap();
        assert!(edited.contains_key("hook-7"));
        let added = draft.patch(None, &saved, &choices, 7).unwrap();
        assert!(added.contains_key("hook-7-1"));
        // A saved hook that names no agent opens with every agent chosen.
        let reopened = Draft::from_saved(&saved["hook-7"], &choices);
        assert_eq!(reopened.agents.len(), 3);
    }
}
