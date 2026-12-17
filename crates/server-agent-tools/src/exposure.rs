//! Deferred listing for ACP clients with a limited tool budget.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use tern_server_wire::own_tools::current_tool_name;

use super::{AgentTools, text};

/// The most tools a search answers: upstream's ten, and the panel's one tool,
/// which many searches match beside the tools they are for.
const FOUND: usize = 11;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Deferred,
    Proxy,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "deferred" => Some(Self::Deferred),
            "deferred-proxy" => Some(Self::Proxy),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Exposure {
    loaded: Mutex<Loaded>,
}

#[derive(Default)]
struct Loaded {
    order: VecDeque<String>,
    tools: HashMap<String, HashSet<String>>,
}

impl Exposure {
    pub(crate) fn listed(&self, namespace: &str, name: &str, mode: Option<Mode>) -> bool {
        match (mode, name) {
            (None, "tool_search" | "tool_call") => false,
            (None, _) | (Some(_), "tool_search") | (Some(Mode::Proxy), "tool_call") => true,
            (Some(Mode::Proxy), _) | (Some(Mode::Deferred), "tool_call") => false,
            (Some(Mode::Deferred), name) => self
                .loaded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .tools
                .get(namespace)
                .is_some_and(|tools| tools.contains(name)),
        }
    }

    fn remember(&self, namespace: &str, tools: &[Value]) {
        let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
        loaded.order.retain(|known| known != namespace);
        loaded.order.push_back(namespace.to_owned());
        loaded
            .tools
            .entry(namespace.to_owned())
            .or_default()
            .extend(tools.iter().map(|tool| text(tool, "name").to_owned()));
        while loaded.order.len() > 256 {
            if let Some(oldest) = loaded.order.pop_front() {
                loaded.tools.remove(&oldest);
            }
        }
    }
}

impl AgentTools<'_> {
    pub(crate) fn search(&self, query: &str) -> Value {
        let query = query.to_ascii_lowercase();
        let terms = query
            .split(|char: char| !char.is_ascii_alphanumeric() && char != '_')
            .filter(|term| !term.is_empty())
            .map(current_tool_name)
            .collect::<Vec<_>>();
        let mut ranked = super::TOOLS
            .iter()
            .filter(|tool| {
                let name = text(tool, "name");
                !matches!(name, "tool_search" | "tool_call") && self.available(name)
            })
            .filter_map(|tool| {
                let name = text(tool, "name");
                let description = text(tool, "description").to_lowercase();
                // What one tool for many things is for, as good as its name.
                let tabs = tool["inputSchema"]["properties"]["tab"]["enum"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .flat_map(|tab| tab.split('-'))
                    .collect::<HashSet<_>>();
                let score = terms
                    .iter()
                    .map(|term| {
                        if **term == *name {
                            100
                        } else if name.contains(&**term) || tabs.contains(&**term) {
                            3
                        } else {
                            usize::from(description.contains(&**term))
                        }
                    })
                    .sum::<usize>();
                (score > 0).then_some((score, tool))
            })
            .collect::<Vec<_>>();
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));

        let proxy = self.exposure_mode == Some(Mode::Proxy);
        let mut tools = Vec::new();
        let mut bytes = 12;
        for (_, tool) in ranked.into_iter().take(FOUND) {
            let mut result = json!({"name": tool["name"], "description": tool["description"]});
            if proxy {
                result["inputSchema"] = tool["inputSchema"].clone();
                if bytes + result.to_string().len() > 8_000 {
                    #[expect(
                        clippy::expect_used,
                        reason = "result is the object literal above with inputSchema inserted"
                    )]
                    result
                        .as_object_mut()
                        .expect("tool")
                        .shift_remove("inputSchema");
                }
                bytes += result.to_string().len() + 1;
                if bytes > 8_000 {
                    break;
                }
            }
            tools.push(result);
        }
        if self.exposure_mode == Some(Mode::Deferred) && !tools.is_empty() {
            self.exposure.remember(self.caller.namespace(), &tools);
        }
        json!({"tools": tools})
    }
}
