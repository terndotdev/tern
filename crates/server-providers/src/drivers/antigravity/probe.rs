//! What an Antigravity check reads without starting agy's session: the user's own sign-in and
//! `agy --version` in the existing mode (`antigravityLocal.ts`), the refusal of a version this
//! server does not work with (`runtimeIncompatibility`), and the version a session refused for an
//! executable whose version only a handshake tells (`AntigravityDriver.ts`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tern_server_acp_antigravity::antigravity_serves_tern;
use tern_server_acp_antigravity::support::OPEN_MODEL_ACCESS_RELEASE;
use tokio::io::AsyncReadExt;

use super::installation::Installation;
use crate::manifest::compatibility::broken_version_detail;

const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_OUTPUT_LIMIT: u64 = 4_096;
const GO_KEYRING_BASE64_PREFIX: &str = "go-keyring-base64:";

/// Reads the secret agy keeps in the login Keychain, when there is one to read.
pub type KeychainReader =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Option<String>> + Send + Sync>;

/// The user's own agy sign-in (`LocalAuthState`), without its token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LocalAuth {
    pub authenticated: bool,
    pub account_key: Option<String>,
    pub email: Option<String>,
    pub label: Option<String>,
    /// The token file it came from; none when it came from the Keychain.
    pub token_path: Option<PathBuf>,
    /// A digest of the stored sign-in, which tells a new `agy acp --login` apart from a sign-in
    /// agy refused; never the token itself.
    pub stored: Option<String>,
}

fn non_empty(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The SHA-256 of `text`, in hex.
fn hex_digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `parseStoredToken`: a sign-in agy stored, as the account it is; never its token.
pub(crate) fn parse_stored_token(raw: &str) -> Option<LocalAuth> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let decoded = match trimmed.strip_prefix(GO_KEYRING_BASE64_PREFIX) {
        Some(encoded) => String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .ok()?,
        )
        .into_owned(),
        None => trimmed.to_owned(),
    };
    let record: Value = serde_json::from_str(&decoded).ok()?;
    let token = record.get("token").filter(|token| token.is_object())?;
    let credential =
        non_empty(&token["refresh_token"]).or_else(|| non_empty(&token["access_token"]))?;
    let email = non_empty(&record["id_token_email"]);
    // The CLI can leave the email out; the login still needs an identity.
    let account_key = email.clone().unwrap_or_else(|| hex_digest(&credential));
    Some(LocalAuth {
        authenticated: true,
        account_key: Some(account_key),
        email,
        label: non_empty(&record["tier_display_name"]).or_else(|| non_empty(&record["user_tier"])),
        token_path: None,
        stored: Some(hex_digest(trimmed)),
    })
}

/// `readLocalAgyAuth`: the Keychain entry agy keeps, unless tern's Keychain use is off or agy
/// keeps its sign-in in a file; else the file under the user's profile.
pub(crate) async fn read_local_auth(
    environment: &HashMap<String, String>,
    gemini_home: &Path,
    keychain: Option<&KeychainReader>,
) -> LocalAuth {
    let force_file = environment
        .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true") || value.trim() == "1");
    let skip_keychain =
        environment.get("TERN_KEYCHAIN").map(String::as_str) == Some("off") || force_file;
    if !skip_keychain
        && let Some(read) = keychain
        && let Some(parsed) = read().await.as_deref().and_then(parse_stored_token)
    {
        return parsed;
    }
    let token_path = gemini_home
        .join("antigravity-cli")
        .join("antigravity-oauth-token");
    let read = tokio::fs::read(&token_path).await.ok();
    match read.and_then(|raw| parse_stored_token(&String::from_utf8_lossy(&raw))) {
        Some(parsed) => LocalAuth {
            token_path: Some(token_path),
            ..parsed
        },
        None => LocalAuth::default(),
    }
}

/// `readLocalAgyVersion`: the first word `agy --version` prints, or none when it fails.
pub(crate) async fn read_local_version(
    executable: &Path,
    environment: &HashMap<String, String>,
) -> Option<String> {
    let run = async {
        let mut command = tokio::process::Command::new(executable);
        command
            .arg("--version")
            .env_clear()
            .envs(environment)
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = tern_server_process::spawn(&mut command).ok()?;
        let mut stdout = Vec::new();
        if let Some(pipe) = child.stdout.take() {
            let _ = pipe
                .take(VERSION_OUTPUT_LIMIT)
                .read_to_end(&mut stdout)
                .await;
        }
        if !child.wait().await.ok()?.success() {
            return None;
        }
        String::from_utf8_lossy(&stdout)
            .split_whitespace()
            .next()
            .map(str::to_owned)
    };
    tokio::time::timeout(VERSION_TIMEOUT, run)
        .await
        .ok()
        .flatten()
}

/// How a refused runtime is updated.
pub(crate) enum Update<'a> {
    /// tern's managed release: in Antigravity setup.
    Managed,
    /// An executable a managed instance found or was given.
    Executable(&'a Path),
    /// The user's own agy CLI.
    Cli(&'a Path),
}

/// `runtimeIncompatibility`: why agy at `version` cannot run here, when it cannot.
pub(crate) fn runtime_incompatibility(
    installation: &Installation,
    version: &str,
    update: Update<'_>,
) -> Option<String> {
    if version.is_empty() {
        return None;
    }
    let action = match update {
        Update::Managed => "Update it in Antigravity setup".to_owned(),
        Update::Executable(path) => {
            format!("Update the Antigravity executable at {}", path.display())
        }
        Update::Cli(path) => format!("Update the agy CLI at {}", path.display()),
    };
    let rating = installation.compatibility(version);
    if let Some(refused) =
        broken_version_detail("Antigravity", version, rating.as_ref(), Some(&action))
    {
        return Some(refused);
    }
    let release = OPEN_MODEL_ACCESS_RELEASE
        .map(|part| part.to_string())
        .join(".");
    match antigravity_serves_tern(version) {
        Some(true) => None,
        Some(false) => Some(format!(
            "Antigravity {version} only serves allowlisted editors, not tern. {action} to {release} or newer, then retry."
        )),
        None => Some(format!(
            "Could not verify the Antigravity version. {action} to {release} or newer, then retry."
        )),
    }
}

/// The floor for managed personal Google profiles is a compatibility policy,
/// not a capability advertised by the ACP handshake.
pub(super) fn google_incompatibility(
    installation: &Installation,
    version: Option<&str>,
    update: Update<'_>,
) -> Option<String> {
    use tern_server_provider::semver;
    let detail = "Managed Google sign-in needs a supported Antigravity CLI version (1.5.30 or newer). Update Antigravity and try again.";
    let reported = version.unwrap_or_default().trim();
    let release = reported
        .strip_prefix("agy_acp_server_")
        .or_else(|| reported.strip_prefix('v'))
        .unwrap_or(reported);
    let release = release.split([' ', '(', '_']).next().unwrap_or_default();
    if antigravity_serves_tern(reported) != Some(true)
        || !semver::is_version(release)
        || semver::compare(release, "1.5.30").is_lt()
        || installation.withdrawn(release)
    {
        return Some(detail.into());
    }
    runtime_incompatibility(installation, release, update)
}

/// An executable file as it was when a version was read off it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    path: PathBuf,
    target: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

/// `externalExecutableIdentity`.
pub(crate) fn file_identity(path: &Path) -> Option<FileIdentity> {
    let target = tern_server_paths::canonicalize(path).ok()?;
    let info = std::fs::metadata(&target).ok()?;
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt;
        (info.dev(), info.ino())
    };
    #[cfg(not(unix))]
    let (device, inode) = (0, 0);
    Some(FileIdentity {
        path: path.to_path_buf(),
        target,
        device,
        inode,
        size: info.len(),
        modified: info.modified().ok(),
    })
}

/// The version a session's handshake refused for an executable that tells its version only
/// then, remembered while the file stays the same, so a check keeps showing the refusal.
#[derive(Default)]
pub(crate) struct Rejections {
    next_attempt: u64,
    completed_attempt: u64,
    rejected: Option<(FileIdentity, String)>,
}

/// What a session's start noted before its handshake.
#[derive(Debug, Clone, Default)]
pub(crate) struct Attempt {
    number: u64,
    identity: Option<FileIdentity>,
}

impl Rejections {
    /// What a check makes of it for `path` (`version` is the executable's own): the version to
    /// rate, and a version a changed file no longer has.
    pub(crate) fn for_check(
        &mut self,
        path: &Path,
        version: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        let previous = self.rejected.clone();
        let identity = version
            .is_none()
            .then(|| previous.as_ref().and_then(|_| file_identity(path)))
            .flatten();
        let remembered = self
            .rejected
            .as_ref()
            .filter(|(rejected, _)| Some(rejected) == identity.as_ref())
            .map(|(_, version)| version.clone());
        let invalidated = previous
            .filter(|_| identity.is_some() && remembered.is_none())
            .map(|(_, version)| version);
        if invalidated.is_some() || version.is_some() {
            self.rejected = None;
        }
        (version.map(str::to_owned).or(remembered), invalidated)
    }

    /// `startCompatible`'s first half: a start without the thread's own variables (a launcher
    /// may pick another runtime by them) notes the file before its handshake.
    pub(crate) fn begin(
        &mut self,
        path: &Path,
        version: Option<&str>,
        thread_env: bool,
    ) -> Attempt {
        if version.is_some() || thread_env {
            return Attempt::default();
        }
        self.next_attempt += 1;
        Attempt {
            number: self.next_attempt,
            identity: file_identity(path),
        }
    }

    /// The handshake's version, refused or not. A late or unversioned handshake never replaces
    /// what a later one found.
    pub(crate) fn finish(&mut self, attempt: Attempt, version: Option<&str>, refused: bool) {
        let (Some(version), Some(identity)) = (version.filter(|v| !v.is_empty()), attempt.identity)
        else {
            return;
        };
        if attempt.number > self.completed_attempt {
            self.completed_attempt = attempt.number;
            self.rejected = refused.then(|| (identity, version.to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_sign_in_reads_as_its_account_without_its_token() {
        let raw = r#"{"token":{"refresh_token":" r "},"id_token_email":"a@b.c","user_tier":"Pro"}"#;
        let parsed = parse_stored_token(raw).unwrap();
        assert_eq!(parsed.account_key.as_deref(), Some("a@b.c"));
        assert_eq!(parsed.label.as_deref(), Some("Pro"));
        let encoded = format!(
            "go-keyring-base64:{}",
            base64::engine::general_purpose::STANDARD.encode(r#"{"token":{"access_token":"x"}}"#)
        );
        let anonymous = parse_stored_token(&encoded).unwrap();
        assert_eq!(anonymous.email, None);
        // `sha256("x")`.
        assert_eq!(
            anonymous.account_key.as_deref(),
            Some("2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881")
        );
        assert_eq!(parse_stored_token(r#"{"token":{}}"#), None);
        assert_eq!(parse_stored_token(""), None);
    }

    #[test]
    fn a_refused_version_stays_while_the_file_does() {
        let dir = tempfile::tempdir().unwrap();
        let agy = dir.path().join("agy");
        std::fs::write(&agy, "one").unwrap();
        let mut rejections = Rejections::default();
        let attempt = rejections.begin(&agy, None, false);
        rejections.finish(attempt, Some("1.4.0"), true);
        assert_eq!(
            rejections.for_check(&agy, None),
            (Some("1.4.0".into()), None)
        );
        assert_eq!(
            rejections.for_check(&agy, None),
            (Some("1.4.0".into()), None)
        );
        std::fs::write(&agy, "a newer build").unwrap();
        assert_eq!(
            rejections.for_check(&agy, None),
            (None, Some("1.4.0".into()))
        );
        assert_eq!(rejections.for_check(&agy, None), (None, None));
        // A start with the thread's own variables tells nothing about the file.
        let attempt = rejections.begin(&agy, None, true);
        rejections.finish(attempt, Some("1.4.0"), true);
        assert_eq!(rejections.for_check(&agy, None), (None, None));
        // A late handshake does not replace a newer one.
        let first = rejections.begin(&agy, None, false);
        let second = rejections.begin(&agy, None, false);
        rejections.finish(second, Some("1.5.2"), false);
        rejections.finish(first, Some("1.4.0"), true);
        assert_eq!(rejections.for_check(&agy, None), (None, None));
    }
}
