//! An MCP server as the form edits it, and the settings patch that saves it.
//!
//! The rules are upstream's `McpServerName` and `McpServerConfig`
//! (`upstream/packages/contracts/src/agentTools.ts`), checked here so the form
//! says what is wrong before the server refuses it.

use std::collections::BTreeMap;

use tern_protocol::mcp::{McpServerConfig, McpStoredAs, McpTransport, McpVariable};

/// Upstream's `MCP_SERVER_NAME_MAX_CHARS`.
const NAME_MAX: usize = 48;
/// The servers every session already gets.
const RESERVED: &[&str] = &["tern", "tern-direct", "t3-code", "t3-code-direct"];

/// How a session reaches the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Stdio,
    Http,
}

/// One environment variable or header in the form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Variable {
    pub name: String,
    /// What the user typed. A saved secret shows empty until it is replaced.
    pub value: String,
    pub sensitive: bool,
    /// The name a saved secret is stored under, while the server keeps one.
    pub saved: Option<String>,
}

impl Variable {
    fn from_saved(variable: &McpVariable) -> Self {
        Self {
            name: variable.name.clone(),
            value: variable.value.clone(),
            sensitive: variable.sensitive,
            saved: (variable.sensitive && variable.value_redacted).then(|| variable.name.clone()),
        }
    }

    /// Whether the row holds nothing worth saving.
    fn blank(&self) -> bool {
        self.name.trim().is_empty() && self.value.is_empty() && self.saved.is_none()
    }
}

/// The server as the form edits it. Each kind keeps its own list, since a
/// secret saved as an environment variable cannot become a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Draft {
    pub name: String,
    pub kind: Kind,
    pub command: String,
    /// One argument per line.
    pub args: String,
    pub url: String,
    pub env: Vec<Variable>,
    pub headers: Vec<Variable>,
    pub enabled: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: Kind::Stdio,
            command: String::new(),
            args: String::new(),
            url: String::new(),
            env: Vec::new(),
            headers: Vec::new(),
            enabled: true,
        }
    }
}

/// Why the form cannot save yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    NameEmpty,
    NameInvalid,
    NameReserved,
    NameTaken,
    CommandEmpty,
    UrlEmpty,
    VariableNameEmpty,
    VariableDuplicate(String),
}

impl Draft {
    /// The form for the saved server `name`. `None` for a kind tern cannot
    /// edit.
    pub fn from_saved(name: &str, config: &McpServerConfig) -> Option<Self> {
        let mut draft = Self {
            name: name.to_owned(),
            enabled: config.enabled,
            ..Self::default()
        };
        match &config.transport {
            McpTransport::Stdio { command, args, env } => {
                draft.command = command.clone();
                draft.args = args.join("\n");
                draft.env = env.iter().map(Variable::from_saved).collect();
            }
            McpTransport::Http { url, headers } => {
                draft.kind = Kind::Http;
                draft.url = url.clone();
                draft.headers = headers.iter().map(Variable::from_saved).collect();
            }
            McpTransport::Other => return None,
        }
        Some(draft)
    }

    /// The variables of the kind chosen.
    fn variables(&self) -> &[Variable] {
        match self.kind {
            Kind::Stdio => &self.env,
            Kind::Http => &self.headers,
        }
    }

    /// The patch that saves the form: the server under its name, and, when
    /// `editing` names it otherwise, the old name removed, with each kept
    /// secret told where it was saved so the server moves it.
    pub fn patch(
        &self,
        editing: Option<&str>,
        saved: &BTreeMap<String, McpServerConfig>,
    ) -> Result<BTreeMap<String, Option<McpServerConfig>>, Problem> {
        let name = self.name.trim();
        check_name(name)?;
        if editing != Some(name) && saved.contains_key(name) {
            return Err(Problem::NameTaken);
        }
        let old = editing.unwrap_or(name);
        let variables = self.saved_variables(old)?;
        let transport = match self.kind {
            Kind::Stdio => {
                let command = self.command.trim();
                if command.is_empty() {
                    return Err(Problem::CommandEmpty);
                }
                McpTransport::Stdio {
                    command: command.to_owned(),
                    args: arguments(&self.args),
                    env: variables,
                }
            }
            Kind::Http => {
                let url = self.url.trim();
                if url.is_empty() {
                    return Err(Problem::UrlEmpty);
                }
                McpTransport::Http {
                    url: url.to_owned(),
                    headers: variables,
                }
            }
        };
        let mut patch = BTreeMap::new();
        if let Some(old) = editing.filter(|old| *old != name) {
            patch.insert(old.to_owned(), None);
        }
        patch.insert(
            name.to_owned(),
            Some(McpServerConfig {
                enabled: self.enabled,
                transport,
            }),
        );
        Ok(patch)
    }

    /// The variables of the kind chosen as they are saved. A saved secret
    /// left as it was goes back redacted, which keeps it; a typed value
    /// replaces it. Rows left blank are dropped.
    fn saved_variables(&self, server: &str) -> Result<Vec<McpVariable>, Problem> {
        let mut seen: Vec<&str> = Vec::new();
        let mut variables = Vec::new();
        for variable in self.variables().iter().filter(|row| !row.blank()) {
            let name = variable.name.trim();
            if name.is_empty() {
                return Err(Problem::VariableNameEmpty);
            }
            if seen.contains(&name) {
                return Err(Problem::VariableDuplicate(name.to_owned()));
            }
            seen.push(name);
            let keeps = variable.sensitive && variable.value.is_empty();
            let saved = variable.saved.as_deref().filter(|_| keeps);
            variables.push(McpVariable {
                name: name.to_owned(),
                value: variable.value.clone(),
                sensitive: variable.sensitive,
                value_redacted: saved.is_some(),
                stored_as: saved.map(|saved| McpStoredAs {
                    server: server.to_owned(),
                    variable: saved.to_owned(),
                }),
            });
        }
        Ok(variables)
    }
}

/// `McpServerName`.
fn check_name(name: &str) -> Result<(), Problem> {
    if name.is_empty() {
        return Err(Problem::NameEmpty);
    }
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !valid || name.len() > NAME_MAX {
        return Err(Problem::NameInvalid);
    }
    if RESERVED.contains(&name) {
        return Err(Problem::NameReserved);
    }
    Ok(())
}

/// The arguments, one per line, without blank lines.
fn arguments(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_secret(name: &str) -> McpVariable {
        McpVariable {
            name: name.into(),
            sensitive: true,
            value_redacted: true,
            ..McpVariable::default()
        }
    }

    fn http(headers: Vec<McpVariable>) -> McpServerConfig {
        McpServerConfig {
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example/a".into(),
                headers,
            },
        }
    }

    #[test]
    fn a_new_command_server_saves_its_arguments_one_per_line() {
        let draft = Draft {
            name: " files ".into(),
            command: " npx ".into(),
            args: "-y\n\n  @scope/server  \n/tmp/a b\n".into(),
            env: vec![
                Variable {
                    name: "MODE".into(),
                    value: "fast".into(),
                    ..Variable::default()
                },
                Variable::default(),
            ],
            ..Draft::default()
        };
        let patch = draft.patch(None, &BTreeMap::new()).unwrap();
        assert_eq!(
            patch["files"],
            Some(McpServerConfig {
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "@scope/server".into(), "/tmp/a b".into()],
                    env: vec![McpVariable {
                        name: "MODE".into(),
                        value: "fast".into(),
                        ..McpVariable::default()
                    }],
                },
            })
        );
    }

    #[test]
    fn a_rename_keeps_saved_secrets_and_drops_the_old_name() {
        let saved = BTreeMap::from([("linear".to_owned(), http(vec![saved_secret("Auth")]))]);
        let mut draft = Draft::from_saved("linear", &saved["linear"]).unwrap();
        draft.name = "issues".into();
        draft.headers[0].name = "Authorization".into();
        let patch = draft.patch(Some("linear"), &saved).unwrap();
        assert_eq!(patch["linear"], None);
        let Some(McpServerConfig {
            transport: McpTransport::Http { headers, .. },
            ..
        }) = &patch["issues"]
        else {
            panic!("an HTTP server");
        };
        assert_eq!(
            headers[0],
            McpVariable {
                name: "Authorization".into(),
                value: String::new(),
                sensitive: true,
                value_redacted: true,
                stored_as: Some(McpStoredAs {
                    server: "linear".into(),
                    variable: "Auth".into(),
                }),
            }
        );

        // A typed value replaces the saved one, and plain text drops it.
        draft.headers[0].value = "fake-new".into();
        let patch = draft.patch(Some("linear"), &saved).unwrap();
        let Some(McpServerConfig {
            transport: McpTransport::Http { headers, .. },
            ..
        }) = &patch["issues"]
        else {
            panic!("an HTTP server");
        };
        assert!(!headers[0].value_redacted && headers[0].stored_as.is_none());
    }

    #[test]
    fn the_form_says_what_upstream_would_refuse() {
        let saved = BTreeMap::from([("linear".to_owned(), http(Vec::new()))]);
        let named = |name: &str| Draft {
            name: name.into(),
            command: "x".into(),
            ..Draft::default()
        };
        let problem = |draft: Draft| draft.patch(None, &saved).unwrap_err();
        assert_eq!(problem(named("  ")), Problem::NameEmpty);
        assert_eq!(problem(named("Linear")), Problem::NameInvalid);
        assert_eq!(problem(named("1st")), Problem::NameInvalid);
        assert_eq!(problem(named(&"a".repeat(49))), Problem::NameInvalid);
        assert_eq!(problem(named("tern")), Problem::NameReserved);
        assert_eq!(problem(named("t3-code")), Problem::NameReserved);
        assert_eq!(problem(named("linear")), Problem::NameTaken);
        assert!(named("linear").patch(Some("linear"), &saved).is_ok());
        assert_eq!(
            problem(Draft {
                command: " ".into(),
                ..named("a")
            }),
            Problem::CommandEmpty
        );
        assert_eq!(
            problem(Draft {
                kind: Kind::Http,
                ..named("a")
            }),
            Problem::UrlEmpty
        );
        let row = |name: &str| Variable {
            name: name.into(),
            value: "v".into(),
            ..Variable::default()
        };
        assert_eq!(
            problem(Draft {
                env: vec![row(" ")],
                ..named("a")
            }),
            Problem::VariableNameEmpty
        );
        assert_eq!(
            problem(Draft {
                env: vec![row("A"), row(" A ")],
                ..named("a")
            }),
            Problem::VariableDuplicate("A".into())
        );
    }

    #[test]
    fn a_kind_tern_cannot_edit_opens_no_form() {
        let other = McpServerConfig {
            enabled: false,
            transport: McpTransport::Other,
        };
        assert_eq!(Draft::from_saved("x", &other), None);
    }
}
