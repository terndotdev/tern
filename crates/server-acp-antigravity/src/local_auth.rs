//! The local agy account in its system credential store or fallback files.
//! The platform reader stays with the server. Neither the account nor the
//! comparison used for external sign-in changes contains a raw token.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde_json::Value;
use tern_server_wire::encoding::sha256_hex;

pub const MAX_STORE_BYTES: u64 = 1024 * 1024;

pub const GOOGLE_TOKEN_FILES: [&str; 3] = [
    "antigravity-oauth-token",
    "antigravity-oauth-token-unified",
    "antigravity-oauth-token-unified-session",
];

const GO_KEYRING_BASE64_PREFIX: &str = "go-keyring-base64:";

/// Reads the secret agy keeps in the login Keychain, when there is one to read.
pub type KeychainReader =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Option<String>> + Send + Sync>;

/// The user's own agy sign-in (`LocalAuthState`), without its token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalAuth {
    pub authenticated: bool,
    /// The account eligible for a usage check, if the store supports one.
    pub account_key: Option<String>,
    pub email: Option<String>,
    pub label: Option<String>,
    /// The CLI token file that can be copied for a usage check.
    pub token_path: Option<PathBuf>,
    /// A digest of the stored sign-in, which tells a new `agy acp --login` apart from a sign-in
    /// agy refused; never the token itself.
    pub stored: Option<String>,
}

impl LocalAuth {
    /// Token renewal alone does not change the account. Unified and ACP stores
    /// can identify it by email even when they cannot supply a usage key.
    pub fn same_account(&self, other: &Self) -> bool {
        self.authenticated == other.authenticated
            && match (&self.email, &other.email) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                (None, None) => self.account_key == other.account_key,
                _ => false,
            }
    }
}

fn non_empty(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `parseStoredToken`: a sign-in agy stored, as the account it is; never its token.
pub fn parse_stored_token(raw: &str) -> Option<LocalAuth> {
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
    let account_key = email
        .clone()
        .unwrap_or_else(|| sha256_hex(credential.as_bytes()));
    Some(LocalAuth {
        authenticated: true,
        account_key: Some(account_key),
        email,
        label: non_empty(&record["tier_display_name"]).or_else(|| non_empty(&record["user_tier"])),
        token_path: None,
        stored: Some(sha256_hex(trimmed.as_bytes())),
    })
}

/// `readLocalAgyAuth`: the Keychain entry agy keeps, unless tern's Keychain use is off or agy
/// keeps its sign-in in a file; otherwise check the stores under the user's profile.
pub async fn read_local_auth(
    environment: &HashMap<String, String>,
    gemini_home: &Path,
    keychain: Option<&KeychainReader>,
) -> LocalAuth {
    if !crate::local::file_storage_forced(environment)
        && let Some(read) = keychain
        && let Ok(Some(raw)) = tokio::time::timeout(Duration::from_secs(5), read()).await
        && let Some(parsed) = parse_stored_token(&raw)
    {
        return parsed;
    }
    let home = gemini_home.to_owned();
    tokio::task::spawn_blocking(move || file_auth(&home))
        .await
        .unwrap_or_default()
}

fn file_auth(home: &Path) -> LocalAuth {
    for folder in ["antigravity-cli", "antigravity-acp"] {
        let dir = home.join(folder);
        for name in GOOGLE_TOKEN_FILES {
            let path = dir.join(name);
            let cli = folder == "antigravity-cli" && name == GOOGLE_TOKEN_FILES[0];
            if let Some(mut auth) = read_store(&path, cli) {
                if cli {
                    auth.token_path = Some(path);
                } else {
                    // Don't copy a Unified or ACP store into a CLI home for `agy usage`.
                    auth.account_key = None;
                }
                return auth;
            }
        }
    }
    LocalAuth::default()
}

fn read_store(path: &Path, cli: bool) -> Option<LocalAuth> {
    use std::io::Read;

    // Preserve links to the original CLI file. Don't follow links at new probe locations.
    let resolved;
    let path = if cli {
        resolved = tern_server_paths::canonicalize(path).ok()?;
        &resolved
    } else {
        if !path.parent()?.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        path
    };
    let file = tern_server_paths::access::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut raw = String::new();
    file.take(MAX_STORE_BYTES + 1)
        .read_to_string(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_STORE_BYTES {
        return None;
    }
    parse_stored_token(&raw)
}

#[cfg(test)]
mod tests {
    use tern_server_paths::testing::link;

    use super::*;

    const FILE: &str =
        r#"{"token":{"access_token":"fake-file"},"id_token_email":"file@example.invalid"}"#;

    #[test]
    fn account_changes_ignore_renewal_but_include_switches_and_sign_out() {
        let first = parse_stored_token(FILE).unwrap();
        let renewed = parse_stored_token(&FILE.replace("fake-file", "fake-renewed")).unwrap();
        let second = parse_stored_token(&FILE.replace("file@", "other@")).unwrap();
        assert!(first.same_account(&renewed));
        assert!(!first.same_account(&second));
        assert!(!first.same_account(&LocalAuth::default()));
    }

    #[tokio::test]
    async fn existing_sign_in_checks_each_store_but_only_copies_the_cli_token_for_usage() {
        let home = tempfile::tempdir().unwrap();
        let malformed: KeychainReader = Arc::new(|| Box::pin(async { Some("invalid".into()) }));
        for folder in ["antigravity-cli", "antigravity-acp"] {
            let dir = home.path().join(folder);
            std::fs::create_dir(&dir).unwrap();
            for name in GOOGLE_TOKEN_FILES {
                let path = dir.join(name);
                std::fs::write(&path, FILE).unwrap();
                let auth = read_local_auth(&HashMap::new(), home.path(), Some(&malformed)).await;
                assert!(auth.authenticated, "{folder}/{name}");
                assert_eq!(auth.email.as_deref(), Some("file@example.invalid"));
                let cli = folder == "antigravity-cli" && name == "antigravity-oauth-token";
                assert_eq!(auth.account_key.is_some(), cli);
                assert_eq!(auth.token_path.as_ref(), cli.then_some(&path));
                std::fs::write(path, "invalid").unwrap();
            }
        }
        let auth = read_local_auth(&HashMap::new(), home.path(), None).await;
        assert_eq!(auth, LocalAuth::default());
    }

    #[tokio::test]
    async fn file_mode_skips_the_keychain_and_prefers_the_original_cli_file() {
        let home = tempfile::tempdir().unwrap();
        let cli = home.path().join("antigravity-cli");
        std::fs::create_dir(&cli).unwrap();
        let original = cli.join("antigravity-oauth-token");
        std::fs::write(&original, FILE).unwrap();
        std::fs::write(cli.join("antigravity-oauth-token-unified"), FILE).unwrap();
        let forbidden: KeychainReader = Arc::new(|| panic!("unexpected keychain lookup"));
        for (name, value) in [
            ("TERN_KEYCHAIN", "off"),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1"),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", " True "),
        ] {
            let env = HashMap::from([(name.to_owned(), value.to_owned())]);
            let auth = read_local_auth(&env, home.path(), Some(&forbidden)).await;
            assert_eq!(auth.token_path.as_ref(), Some(&original));
        }
    }

    #[tokio::test]
    async fn the_keychain_wins_over_a_stale_file_without_keeping_the_secret() {
        let home = tempfile::tempdir().unwrap();
        let cli = home.path().join("antigravity-cli");
        std::fs::create_dir(&cli).unwrap();
        std::fs::write(cli.join("antigravity-oauth-token"), FILE).unwrap();
        let reader: KeychainReader = Arc::new(|| {
            Box::pin(async {
                Some(r#"{"token":{"refresh_token":"fake-secret"},"id_token_email":"key@example.invalid"}"#.into())
            })
        });
        let auth = read_local_auth(&HashMap::new(), home.path(), Some(&reader)).await;
        assert_eq!(auth.email.as_deref(), Some("key@example.invalid"));
        assert!(auth.token_path.is_none());
        assert!(!format!("{auth:?}").contains("fake-secret"));
    }

    /// A home with a token in a folder that is no store.
    fn home_with_a_token_elsewhere() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        for folder in ["antigravity-cli", "other"] {
            std::fs::create_dir(home.path().join(folder)).unwrap();
        }
        let token = home.path().join("other/antigravity-oauth-token");
        std::fs::write(&token, FILE).unwrap();
        (home, token)
    }

    #[test]
    fn new_store_locations_ignore_linked_folders_and_oversized_files() {
        let (home, token) = home_with_a_token_elsewhere();
        let (other, acp) = (token.parent().unwrap(), home.path().join("antigravity-acp"));
        link(other, &acp).unwrap();
        std::fs::write(
            (home.path()).join("antigravity-cli/antigravity-oauth-token-unified-session"),
            format!("{FILE}{}", " ".repeat(1024 * 1024)),
        )
        .unwrap();
        assert_eq!(file_auth(home.path()), LocalAuth::default());
        // The folder itself, in the link's place, is a store.
        tern_server_paths::links::remove(&acp).unwrap();
        std::fs::rename(other, &acp).unwrap();
        assert!(file_auth(home.path()).email.is_some());
    }

    #[test]
    fn a_linked_token_file_is_read_only_where_agy_first_kept_it() {
        let (home, token) = home_with_a_token_elsewhere();
        let cli = home.path().join("antigravity-cli");
        link(&token, &cli.join("antigravity-oauth-token-unified")).unwrap();
        assert_eq!(file_auth(home.path()), LocalAuth::default());
        let original = cli.join("antigravity-oauth-token");
        link(&token, &original).unwrap();
        assert_eq!(file_auth(home.path()).token_path, Some(original));
    }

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
}
