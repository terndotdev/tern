//! Settings discovery for Git and the GitHub CLI on the server host.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_wire::github::account_name;
use tokio::process::Command;

use super::{Client, Host};
use crate::source_control::process::Process;

impl Client {
    pub(in crate::source_control) async fn discovery(&self) -> Value {
        let process = Process::default();
        let mut git = Command::new("git");
        git.arg("--version");
        let (git_version, gh_version, status) = tokio::join!(
            process.read(git, Duration::from_secs(5), 1024),
            self.credentials.gh(&["--version"]),
            self.credentials.gh(&["auth", "status", "--json", "hosts"]),
        );
        let git_version = git_version
            .ok()
            .as_deref()
            .and_then(|bytes| version(bytes, "git version "));
        let gh_version = gh_version
            .ok()
            .as_deref()
            .and_then(|bytes| version(bytes, "gh version "));
        let accounts = status
            .ok()
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
            .map(|status| cli_accounts(&status));
        let device = |kind, label, executable, version: Option<String>, install| {
            json!({
                "kind": kind, "label": label, "executable": executable,
                "status": if version.is_some() { "available" } else { "missing" },
                "version": version, "installHint": install, "detail": null
            })
        };
        let mut git = device("git", "Git", "git", git_version, "Install Git");
        git["implemented"] = json!(true);
        let mut gh = device("github", "GitHub", "gh", gh_version, "Install GitHub CLI");
        let active = accounts
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|account| account["active"] == true && account["authenticated"] == true);
        gh["auth"] = json!({
            "status": if active.is_some() { "authenticated" } else if accounts.is_some() {
                "unauthenticated"
            } else { "unknown" },
            "account": active.map(|item| &item["account"]),
            "host": active.map(|item| &item["host"]),
            "detail": null,
            "accounts": accounts.unwrap_or_default(),
        });
        gh["appSignIn"] = json!(self.app.is_some());
        json!({"versionControlSystems": [git], "sourceControlProviders": [gh], "mergeHostChoices": true})
    }
}

fn version(bytes: &[u8], prefix: &str) -> Option<String> {
    let version = std::str::from_utf8(bytes)
        .ok()?
        .strip_prefix(prefix)?
        .split_whitespace()
        .next()?;
    (version.len() <= 64
        && version.as_bytes()[0].is_ascii_digit()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
    .then(|| version.to_owned())
}

fn cli_accounts(status: &Value) -> Vec<Value> {
    let mut accounts = Vec::new();
    if let Some(hosts) = status["hosts"].as_object() {
        for (host, items) in hosts {
            let (Ok(host), Some(items)) = (Host::parse(host), items.as_array()) else {
                continue;
            };
            for item in items {
                let Some(login) = item["login"].as_str().filter(|login| account_name(login)) else {
                    continue;
                };
                accounts.push(json!({
                    "host": host.as_str(), "account": login, "active": item["active"] == true,
                    "authenticated": item["state"] == "success"
                }));
            }
        }
    }
    accounts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_status_exports_only_account_metadata() {
        let status = json!({"hosts": {
            "github.com": [{"login": "demo", "active": true, "state": "error",
                "error": "fake-token-in-error", "token": "fake-stored-token"}],
            "unsafe.example/path": [{"login": "demo"}]
        }});
        assert_eq!(
            cli_accounts(&status),
            [json!({
                "host": "github.com", "account": "demo", "active": true, "authenticated": false
            })]
        );
    }
}
