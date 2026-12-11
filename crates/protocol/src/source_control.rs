//! GitHub and Git settings on the selected server.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

pub const DISCOVER: &str = "server.discoverSourceControl";
pub const SIGN_IN_START: &str = "sourceControl.signInStart";
pub const SIGN_IN_WAIT: &str = "sourceControl.signInWait";
pub const SIGN_IN_CANCEL: &str = "sourceControl.signInCancel";
/// Whether the server's forge account has starred a repository: `true` or `false` when the forge
/// says so. tern's server fails with a [`StarError`] when it cannot say, where upstream answers
/// `false`.
pub const STARRED: &str = "sourceControl.starred";
/// Stars a repository as the server's forge account: `true` once it is starred. tern's server
/// fails with a [`StarError`] when it is not, where upstream answers `false`.
pub const STAR: &str = "sourceControl.star";

/// Which repository [`STARRED`] and [`STAR`] are about, as upstream's
/// `SourceControlStarredInput`.
#[derive(Debug, Serialize)]
pub struct StarredInput {
    pub provider: &'static str,
    pub host: &'static str,
    /// `owner/name`.
    pub repository: &'static str,
}

impl StarredInput {
    /// tern's own repository.
    pub const TERN: Self = Self {
        provider: "github",
        host: "github.com",
        repository: "terndotdev/tern",
    };
}

/// Why tern's server could not say whether a repository is starred, or could not star it, as its
/// `SourceControlStarError` says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StarError {
    /// One of the `STAR_*` reasons; another is a failure this version of tern does not know.
    pub reason: String,
    /// What went wrong, in English, for the log.
    #[serde(default)]
    pub detail: String,
}

/// The server holds no credential for the host.
pub const STAR_SIGNED_OUT: &str = "signed-out";
/// The forge refused the credential, or the credential may not star.
pub const STAR_NOT_ALLOWED: &str = "not-allowed";
/// The forge's rate limit is used up for now.
pub const STAR_RATE_LIMITED: &str = "rate-limited";
/// The server could not reach the forge.
pub const STAR_OFFLINE: &str = "offline";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    pub version_control_systems: Vec<Tool>,
    pub source_control_providers: Vec<Tool>,
    /// Native servers apply a change to one host without replacing the rest.
    #[serde(default)]
    pub merge_host_choices: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub kind: String,
    pub status: String,
    pub version: Option<String>,
    #[serde(default)]
    pub auth: Option<CliAuth>,
    #[serde(default)]
    pub app_sign_in: bool,
}

#[derive(Deserialize)]
pub struct CliAuth {
    pub status: String,
    #[serde(default)]
    pub accounts: Vec<CliAccount>,
}

#[derive(Deserialize)]
pub struct CliAccount {
    pub host: String,
    pub account: String,
    pub active: bool,
    pub authenticated: bool,
}

#[derive(Serialize)]
pub struct SignInInput {
    pub provider: &'static str,
    pub host: &'static str,
}

impl SignInInput {
    pub const GITHUB: Self = Self {
        provider: "github",
        host: "github.com",
    };
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInPrompt {
    pub user_code: String,
}

/// Older servers can pass through unknown settings shapes. Keep reading the rest of the config.
pub(crate) fn setting<'de, D, T>(input: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    Ok(serde_json::from_value(Value::deserialize(input)?).unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SourceControlHosts {
    #[serde(deserialize_with = "setting")]
    pub github: GithubSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GithubSettings {
    pub hosts: BTreeMap<String, HostChoice>,
    #[serde(deserialize_with = "configured_hosts")]
    pub tokens: BTreeSet<String>,
    #[serde(deserialize_with = "configured_hosts")]
    pub sign_ins: BTreeSet<String>,
}

fn configured_hosts<'de, D: Deserializer<'de>>(input: D) -> Result<BTreeSet<String>, D::Error> {
    let fields = Value::deserialize(input)?;
    Ok(fields
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(host, value)| {
            let configured =
                value.as_str().is_some_and(|text| !text.is_empty()) || value.is_object();
            configured.then(|| host.clone())
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostChoice {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Default for HostChoice {
    fn default() -> Self {
        Self {
            enabled: true,
            account: None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WritingMode {
    ConventionalCommits,
    Custom,
    #[default]
    #[serde(rename = "repo_conventions", other)]
    RepositoryConventions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritingStyle {
    pub mode: WritingMode,
    pub custom_instructions: String,
    pub follow_change_request_templates: bool,
}

impl Default for WritingStyle {
    fn default() -> Self {
        Self {
            mode: WritingMode::default(),
            custom_instructions: String::new(),
            follow_change_request_templates: true,
        }
    }
}

impl<'de> Deserialize<'de> for WritingStyle {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(input)?;
        if let Some(instructions) = value.as_str().filter(|text| !text.trim().is_empty()) {
            return Ok(Self {
                mode: WritingMode::Custom,
                custom_instructions: instructions.to_owned(),
                ..Self::default()
            });
        }
        Ok(Self {
            mode: serde_json::from_value(value["mode"].clone()).unwrap_or_default(),
            custom_instructions: value["customInstructions"]
                .as_str()
                .unwrap_or_default()
                .into(),
            follow_change_request_templates: value["followChangeRequestTemplates"]
                .as_bool()
                .unwrap_or(true),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriterModel {
    pub instance_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Value>,
}
