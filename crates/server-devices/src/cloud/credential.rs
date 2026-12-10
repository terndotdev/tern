use std::ffi::OsStr;

use serde_json::Value;
use tern_server_store::secret_reference::{self, OnePassword};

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
        match OnePassword::from_settings(value, providers) {
            Some(OnePassword { account, reference }) => Self::OnePassword {
                account,
                field: reference,
            },
            None => Self::Invalid,
        }
    }

    pub async fn read(&self, value: &Value, processes: &Processes) -> Result<String, &'static str> {
        match self {
            Self::None => Ok(value.as_str().unwrap_or_default().trim().into()),
            Self::Invalid => Err(
                "The host's credential reference is invalid or its secret provider is unavailable.",
            ),
            Self::OnePassword { account, field } => {
                let read = OnePassword {
                    account: account.clone(),
                    reference: field.clone(),
                };
                let args = read.args();
                let args = args.each_ref().map(OsStr::new);
                let output = processes
                    .capture(
                        OsStr::new(secret_reference::PROGRAM),
                        &args,
                        ProcessLimits {
                            timeout: secret_reference::READ_TIMEOUT,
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
