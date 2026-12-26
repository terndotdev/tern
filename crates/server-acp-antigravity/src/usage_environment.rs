//! The environment for `agy usage`, with the same storage choice as the instance it checks.

use std::collections::HashMap;
use std::path::Path;

/// `STRIPPED_MANAGED_USAGE_ENV_KEYS`, compared in upper case.
const STRIPPED_MANAGED_KEYS: [&str; 9] = [
    "ELECTRON_RUN_AS_NODE",
    "CHROME_CRASHPAD_PIPE_NAME",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
];

/// `localUsageEnvironment`: the user's agy reads its own sign-in; with tern's Keychain use off,
/// from its file.
pub fn local_environment(base: &HashMap<String, String>, home: &Path) -> HashMap<String, String> {
    let mut env = crate::local::local_agy_environment(base);
    if base.get("TERN_KEYCHAIN").map(String::as_str) == Some("off") {
        env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
    }
    env.insert("HOME".into(), home.display().to_string());
    env
}

/// `managedUsageEnvironment`: the managed profile's sign-in, read from its file.
pub fn managed_environment(base: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = base
        .iter()
        .filter(|(key, _)| !STRIPPED_MANAGED_KEYS.contains(&key.to_uppercase().as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let ssh = base
        .get("SSH_CONNECTION")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".into());
    env.insert("SSH_CONNECTION".into(), ssh);
    env.insert("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into());
    env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
    env
}

/// Point agy at the temporary home containing the single sign-in to check.
pub fn use_token_profile(env: &mut HashMap<String, String>, home: &Path) {
    let path = home.display().to_string();
    env.insert("HOME".into(), path.clone());
    env.insert("USERPROFILE".into(), path);
    env.insert(
        "GEMINI_HOME".into(),
        home.join(".gemini").display().to_string(),
    );
    env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
}
