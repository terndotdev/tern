//! Reads the Google Antigravity CLI (`agy`) sign-in on this Mac from the
//! login Keychain and fallback token file, off the UI thread.
//!
//! `agy` uses `zalando/go-keyring`, which calls `/usr/bin/security` under
//! service `gemini` and account `antigravity`. Reading it with
//! `/usr/bin/security` shares the same trusted tool and avoids Keychain
//! prompts. Parsing and watch state live in `tern_providers::google_accounts`.

use std::fs;
use std::path::{Path, PathBuf};

use tern_providers::google_accounts::{self as logic, Identity};

#[cfg(target_os = "macos")]
const SECURITY: &str = "/usr/bin/security";

/// Where `agy` on this Mac keeps its sign-in.
#[derive(Debug, Clone)]
pub struct Cli {
    token_file: PathBuf,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    service: String,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    account: String,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    keychain: Option<PathBuf>,
}

impl Cli {
    pub fn here() -> Option<Self> {
        let home = std::env::var_os("HOME")?;
        let gemini_home = std::env::var_os("GEMINI_HOME");
        Some(Self {
            token_file: logic::token_file_path(Path::new(&home), gemini_home.as_deref()),
            service: logic::KEYCHAIN_SERVICE.to_owned(),
            account: logic::KEYCHAIN_ACCOUNT.to_owned(),
            keychain: scratch_keychain(),
        })
    }

    /// Reads the signed-in Google account from the login Keychain first, then
    /// from `agy`'s fallback token file.
    pub fn identity(&self) -> Option<Identity> {
        if let Some(raw) = self.keychain_raw()
            && let Some(identity) = logic::identity(&raw)
        {
            return Some(identity);
        }
        let raw = fs::read_to_string(&self.token_file).ok()?;
        logic::identity(&raw)
    }

    #[cfg(target_os = "macos")]
    fn keychain_allowed(&self) -> bool {
        let testing = std::env::var("TERN_KEYCHAIN").is_ok_and(|value| value == "off");
        if testing && self.keychain.is_none() {
            return false;
        }
        let force_file = std::env::var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
            .ok()
            .is_some_and(|value| {
                let trimmed = value.trim();
                trimmed.eq_ignore_ascii_case("true") || trimmed == "1"
            });
        !force_file
    }

    #[cfg(target_os = "macos")]
    fn keychain_raw(&self) -> Option<String> {
        use std::process::{Command, Stdio};

        if !self.keychain_allowed() {
            return None;
        }
        let mut command = Command::new(SECURITY);
        command.args([
            "find-generic-password",
            "-s",
            &self.service,
            "-a",
            &self.account,
            "-w",
        ]);
        if let Some(keychain) = &self.keychain {
            command.arg(keychain);
        }
        let output = command.stdin(Stdio::null()).output().ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout)
            .ok()
            .map(|text| text.trim_end_matches('\n').to_owned())
    }

    #[cfg(not(target_os = "macos"))]
    fn keychain_raw(&self) -> Option<String> {
        None
    }
}

/// For a debug build: a keychain file to read in place of the login Keychain,
/// from `TERN_GOOGLE_KEYCHAIN`.
fn scratch_keychain() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("TERN_GOOGLE_KEYCHAIN").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_identity_from_fallback_token_file() {
        let dir = std::env::temp_dir().join(format!("tern-google-cli-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let token_file = logic::token_file_path(&dir, None);
        fs::create_dir_all(token_file.parent().unwrap()).unwrap();
        let encoded = logic::encode_keyring_value(
            r#"{"token":{"refresh_token":"1//test"},"id_token_email":"dev@example.com","tier_display_name":"Google AI Pro"}"#,
        );
        fs::write(&token_file, encoded).unwrap();

        let cli = Cli {
            token_file,
            service: "tern-test-nonexistent-service".to_owned(),
            account: "tern-test-nonexistent-account".to_owned(),
            keychain: Some(dir.join("missing.keychain-db")),
        };
        let identity = cli.identity().expect("identity from fallback file");
        assert_eq!(identity.id, "dev@example.com");
        assert_eq!(identity.email.as_deref(), Some("dev@example.com"));
        assert_eq!(identity.tier.as_deref(), Some("Google AI Pro"));

        let _ = fs::remove_dir_all(&dir);
    }
}
