//! Local ACP agents in Settings. The person names the program. A saved
//! instance never falls back to another command if that one goes away.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Value, json};
use tern_core::cli;

use super::{ACP_REGISTRY, is_enabled, with_enabled};

pub fn local(entry: &Value) -> bool {
    entry["driver"] == ACP_REGISTRY && entry["config"]["source"] == "local"
}

pub fn enabled(entry: &Value) -> bool {
    is_enabled(Some(entry), ACP_REGISTRY)
}

pub fn label(entry: &Value) -> &str {
    entry["displayName"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| basename(entry["config"]["commandPath"].as_str()?))
        .unwrap_or("ACP")
}

fn basename(path: &str) -> Option<&str> {
    Path::new(path).file_name()?.to_str()
}

pub fn fresh_id() -> String {
    format!("acp_{}", uuid::Uuid::new_v4())
}

// Avoid probing network shares.
fn executable(path: &Path) -> bool {
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next()
        && !matches!(
            prefix.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )
    {
        return false;
    }
    path.is_absolute() && cli::is_executable(path)
}

/// A saved variable is carried through exactly, including its server-side
/// secret reference. Replacing it requires removing that row first.
pub enum Variable {
    Saved(Value),
    New(String, String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Path,
    Argument,
    Variable,
    Changed,
}

pub struct Draft {
    pub name: String,
    pub path: String,
    pub args: Vec<String>,
    pub variables: Vec<Variable>,
    pub enabled: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            name: String::new(),
            path: String::new(),
            args: Vec::new(),
            variables: Vec::new(),
            enabled: true,
        }
    }
}

impl Draft {
    pub fn edit(entry: &Value) -> Result<Self, Error> {
        if !local(entry) {
            return Err(Error::Changed);
        }
        let config = &entry["config"];
        let args = match &config["commandArgs"] {
            Value::Null => vec![],
            Value::Array(args) => args
                .iter()
                .map(|arg| arg.as_str().map(str::to_owned).ok_or(Error::Argument))
                .collect::<Result<_, _>>()?,
            _ => return Err(Error::Argument),
        };
        let variables = match &entry["environment"] {
            Value::Null => vec![],
            Value::Array(rows) => rows.iter().cloned().map(Variable::Saved).collect(),
            _ => return Err(Error::Variable),
        };
        Ok(Self {
            name: entry["displayName"].as_str().unwrap_or_default().into(),
            path: config["commandPath"].as_str().unwrap_or_default().into(),
            args,
            variables,
            enabled: enabled(entry),
        })
    }

    /// Validate outside the UI thread. Even a path on a disconnected volume
    /// can take time to check. The separate off switch skips validation.
    pub fn settings(self, previous: Option<&Value>) -> Result<Value, Error> {
        if previous.is_some_and(|entry| !local(entry)) {
            return Err(Error::Changed);
        }
        let path = self.path.trim();
        if !executable(Path::new(path)) {
            return Err(Error::Path);
        }
        if self.args.iter().any(|arg| arg.contains('\0')) {
            return Err(Error::Argument);
        }
        let mut names = HashSet::new();
        let mut environment = Vec::new();
        for variable in self.variables {
            let row = match variable {
                Variable::Saved(row) => row,
                Variable::New(name, value) => {
                    let name = name.trim();
                    if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                        return Err(Error::Variable);
                    }
                    json!({"name":name,"value":value,"sensitive":true})
                }
            };
            let name = row["name"].as_str().ok_or(Error::Variable)?;
            if !names.insert(name.to_ascii_uppercase()) {
                return Err(Error::Variable);
            }
            environment.push(row);
        }
        let mut entry = with_enabled(previous, ACP_REGISTRY, self.enabled);
        let name = self.name.trim();
        entry["displayName"] = json!(if name.is_empty() {
            basename(path).ok_or(Error::Path)?
        } else {
            name
        });
        entry["environment"] = Value::Array(environment);
        entry["config"]["source"] = json!("local");
        entry["config"]["commandPath"] = json!(path);
        entry["config"]["commandArgs"] = json!(self.args);
        Ok(entry)
    }
}

pub fn disabled(entry: &Value) -> Option<Value> {
    local(entry).then(|| with_enabled(Some(entry), ACP_REGISTRY, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_agent_needs_an_executable_and_goes_by_its_name() {
        let draft = Draft {
            path: "agent".into(),
            ..Draft::default()
        };
        assert_eq!(draft.settings(None), Err(Error::Path));
        let path = std::env::current_exe().unwrap();
        let draft = Draft {
            path: path.to_str().unwrap().into(),
            args: vec!["acp".into()],
            ..Draft::default()
        };
        let entry = draft.settings(None).unwrap();
        assert!(local(&entry) && enabled(&entry));
        assert_eq!(entry["config"]["commandPath"], json!(path));
        assert_eq!(entry["config"]["commandArgs"], json!(["acp"]));
        assert_eq!(Some(label(&entry)), basename(path.to_str().unwrap()));
        assert_ne!(fresh_id(), fresh_id());
    }

    #[test]
    fn editing_keeps_the_agents_options_and_opaque_secrets() {
        let saved = json!({
            "driver":"acpRegistry","enabled":true,
            "config":{"source":"local","commandPath":std::env::current_exe().unwrap(),
                      "commandArgs":["two words",""],"enabled":false,"customModels":["fast"]},
            "environment":[{"name":"OLD","value":"","valueRedacted":true,"sensitive":true}]
        });
        let mut draft = Draft::edit(&saved).unwrap();
        assert!(!draft.enabled);
        draft.enabled = true;
        draft
            .variables
            .push(Variable::New("PROFILE".into(), "a=b".into()));
        let edited = draft.settings(Some(&saved)).unwrap();
        assert!(enabled(&edited));
        assert_eq!(
            edited["config"]["customModels"],
            saved["config"]["customModels"]
        );
        assert_eq!(
            edited["config"]["commandArgs"],
            saved["config"]["commandArgs"]
        );
        assert_eq!(edited["environment"][0], saved["environment"][0]);
        assert_eq!(
            edited["environment"][1],
            json!({"name":"PROFILE","value":"a=b","sensitive":true})
        );
        let mut duplicate = Draft::edit(&edited).unwrap();
        duplicate
            .variables
            .push(Variable::New("PROFILE".into(), "other".into()));
        assert_eq!(duplicate.settings(Some(&edited)), Err(Error::Variable));
        assert!(!enabled(&disabled(&edited).unwrap()));
        let registry = json!({"driver":"acpRegistry","config":{"source":"registry"}});
        assert!(Draft::edit(&registry).is_err());
        assert!(disabled(&registry).is_none());
    }
}
