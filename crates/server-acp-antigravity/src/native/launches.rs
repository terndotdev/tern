//! What a subagent call launches (`antigravitySubagentLaunches`) and the batch text tern stores
//! for it (`describeAntigravitySubagentLaunches`).

use serde_json::{Map, Value};
use tern_server_acp_core::model::js::js_trim;

/// `ANTIGRAVITY_SUBAGENT_BATCH_TITLE`: tern's title for a batch whose launch text it never saw.
pub const ANTIGRAVITY_SUBAGENT_BATCH_TITLE: &str = "Antigravity subagent batch";

/// The input cannot launch this many swarm workers: a huge `n` must not allocate a launch per
/// requested worker.
const MAX_SWARM_ADD_LAUNCHES: usize = 64;

/// One child a subagent call launches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildLaunch {
    pub role: String,
    pub prompt: String,
}

/// A batch's title and prompt, as tern stores them; reads match permission-prompt tool call ids
/// against this exact text. A batch from before tern kept its text has no title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchLaunch {
    pub title: Option<String>,
    pub prompt: String,
}

/// A Struct's object: JSON objects only, not arrays.
fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// A required string field.
fn string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// An optional string field: `Ok(None)` when absent, an error when it is not a string.
fn optional_string<'a>(object: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(()),
    }
}

/// `LaunchInput`: `{Role, Prompt}`.
fn launch_input(value: &Value) -> Option<ChildLaunch> {
    let object = object(Some(value))?;
    Some(ChildLaunch {
        role: string(object, "Role")?.to_owned(),
        prompt: string(object, "Prompt")?.to_owned(),
    })
}

/// `decodeLaunchInput`: a batch (`{Subagents: [...]}`, from earlier agy releases) or, from
/// agy 1.5, one child with a flat input.
fn classic_launches(input: &Value) -> Option<Vec<ChildLaunch>> {
    let object = object(Some(input))?;
    let batch = object
        .get("Subagents")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .and_then(|entries| entries.iter().map(launch_input).collect::<Option<Vec<_>>>());
    batch.or_else(|| launch_input(input).map(|launch| vec![launch]))
}

/// `swarmAddLaunches`: the workers a native `swarm` call with `action: "add"` launches.
fn swarm_add_launches(input: &Value) -> Option<Vec<ChildLaunch>> {
    let object = object(Some(input))?;
    let action = string(object, "action")?;
    let name = optional_string(object, "name").ok()?;
    let role = optional_string(object, "role").ok()?;
    let brief = optional_string(object, "brief").ok()?;
    let n = match object.get("n") {
        None => None,
        Some(Value::Number(number)) => number.as_f64(),
        Some(_) => return None,
    };
    let tasks = match object.get("tasks") {
        None => Vec::new(),
        Some(Value::Array(tasks)) => tasks
            .iter()
            .map(|task| task.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
        Some(_) => return None,
    };
    if js_trim(action).to_lowercase() != "add" {
        return None;
    }
    let base_name = name.map_or("", |name| {
        let name = js_trim(name);
        name.strip_prefix('@').unwrap_or(name)
    });
    let brief = brief.map_or("", js_trim);
    let requested = n.filter(|n| n.is_finite()).map_or(0.0, f64::trunc);
    let count = (tasks.len() as f64)
        .max(requested)
        .max(1.0)
        .min(MAX_SWARM_ADD_LAUNCHES as f64) as usize;
    let role_suffix = match role {
        Some(role) if !js_trim(role).is_empty() && role != "worker" => {
            format!(" ({})", js_trim(role))
        }
        _ => String::new(),
    };
    let task = |index: usize| tasks.get(index).map_or("", |task| js_trim(task));

    if count == 1 {
        let task = task(0);
        let prompt = if !brief.is_empty() && !task.is_empty() {
            format!("{brief}\n\n{task}")
        } else if !brief.is_empty() {
            brief.to_owned()
        } else {
            task.to_owned()
        };
        let role = if base_name.is_empty() {
            format!("Swarm worker{role_suffix}")
        } else {
            format!("@{base_name}{role_suffix}")
        };
        return Some(vec![ChildLaunch { role, prompt }]);
    }

    Some(
        (0..count)
            .map(|index| {
                let task = task(index);
                // Upstream prefers the task here and the brief for a lone worker.
                let prompt = if !brief.is_empty() && !task.is_empty() {
                    format!("{brief}\n\n{task}")
                } else if !task.is_empty() {
                    task.to_owned()
                } else {
                    brief.to_owned()
                };
                let role = if base_name.is_empty() {
                    format!("Swarm worker {}{role_suffix}", index + 1)
                } else {
                    format!("@{base_name}-{}{role_suffix}", index + 1)
                };
                ChildLaunch { role, prompt }
            })
            .collect(),
    )
}

/// `antigravitySubagentLaunches`: what `invoke_subagent` or a native `swarm` call with
/// `action: "add"` launches; `None` for any other input.
pub fn antigravity_subagent_launches(input: Option<&Value>) -> Option<Vec<ChildLaunch>> {
    let input = input?;
    classic_launches(input).or_else(|| swarm_add_launches(input))
}

/// `describeAntigravitySubagentLaunches`: a batch's title and prompt.
pub fn describe_antigravity_subagent_launches(launches: &[ChildLaunch]) -> BatchLaunch {
    if let [only] = launches {
        return BatchLaunch {
            title: Some(only.role.clone()),
            prompt: only.prompt.clone(),
        };
    }
    BatchLaunch {
        title: Some(
            launches
                .iter()
                .map(|launch| launch.role.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        prompt: launches
            .iter()
            .map(|launch| format!("{}\n{}", launch.role, launch.prompt))
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}
