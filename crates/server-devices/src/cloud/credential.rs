use std::{ffi::OsStr, sync::LazyLock, time::Duration};

use regex::Regex;
use serde_json::Value;

use crate::hub::ProcessLimits;
use crate::process::Processes;

#[derive(Clone, Default, PartialEq)]
pub(super) enum Reference {
    #[default]
    None,
    OnePassword {
        account: String,
        field: String,
    },
    Invalid,
}

impl Reference {
    pub fn from_settings(value: &Value, providers: &Value) -> Self {
        if value.is_null() || value.is_string() {
            return Self::None;
        }
        let Some(id) = value["provider"].as_str().map(str::trim) else {
            return Self::Invalid;
        };
        let provider = &providers[id];
        let Some(account) = provider["config"]["account"].as_str() else {
            return Self::Invalid;
        };
        let Some(field) = value["reference"].as_str().map(str::trim) else {
            return Self::Invalid;
        };
        static ACCOUNT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]*\z").unwrap());
        static FIELD: LazyLock<Regex> = LazyLock::new(|| {
            let name = r"[A-Za-z0-9._-](?:[A-Za-z0-9 ._-]*[A-Za-z0-9._-])?";
            Regex::new(&format!(
                r"\Aop://{name}(?:/{name}){{2,3}}(?:\?[a-z-]+=[A-Za-z0-9_-]+)?\z"
            ))
            .unwrap()
        });
        if provider["kind"] != "one_password"
            || account.len() > 253
            || field.len() > 1024
            || !ACCOUNT.is_match(account)
            || !FIELD.is_match(field)
        {
            return Self::Invalid;
        }
        Self::OnePassword {
            account: account.into(),
            field: field.into(),
        }
    }

    pub async fn read(&self, value: &Value, processes: &Processes) -> Result<String, &'static str> {
        match self {
            Self::None => Ok(value.as_str().unwrap_or_default().trim().into()),
            Self::Invalid => Err(
                "The host's credential reference is invalid or its secret provider is unavailable.",
            ),
            Self::OnePassword { account, field } => {
                let account = format!("--account={account}");
                let args = ["--cache=false", "read", &account, "--no-newline", field];
                let args = args.map(OsStr::new);
                let output = processes
                    .capture(
                        OsStr::new("op"),
                        &args,
                        ProcessLimits {
                            timeout: Duration::from_secs(45),
                            max_output_bytes: 64 * 1024,
                        },
                    )
                    .await
                    .ok();
                output
                    .filter(|result| result.code == 0 && !result.stdout.trim().is_empty())
                    .map(|result| result.stdout.trim().into())
                    .ok_or("Could not read the device host credential from 1Password.")
            }
        }
    }
}
