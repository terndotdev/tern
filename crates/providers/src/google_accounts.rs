//! The Google Antigravity CLI (`agy`) sign-in on this Mac: where `agy` keeps
//! its OAuth token, how it encodes values in the login Keychain, and how tern
//! detects sign-in changes without spawning `agy`.
//!
//! Read from `agy` 1.5.25 (`/opt/homebrew/bin/agy`):
//! - Primary store: macOS login Keychain via `zalando/go-keyring`
//!   (`/usr/bin/security`), service `gemini`, account `antigravity`.
//! - Encoding: plain UTF-8 JSON, or `go-keyring-base64:<standard-base64>`.
//! - Mirror/fallback file: `~/.gemini/antigravity-cli/antigravity-oauth-token`
//!   (or `$GEMINI_HOME/antigravity-cli/antigravity-oauth-token`).
//! - Payload: a single `StoredToken` JSON object holding both the OAuth
//!   `token` (`access_token`, `refresh_token`, `expiry`) and account metadata
//!   (`id_token_email`, `tier_display_name`, `user_tier`, `organization_name`).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;

#[cfg(not(target_family = "wasm"))]
mod cli;

#[cfg(not(target_family = "wasm"))]
pub use cli::Cli;

/// The Keychain service `agy` keeps its OAuth token under.
pub const KEYCHAIN_SERVICE: &str = "gemini";
/// The Keychain account `agy` keeps its OAuth token under.
pub const KEYCHAIN_ACCOUNT: &str = "antigravity";
/// Prefix `zalando/go-keyring` puts before base64-encoded Keychain values.
pub const GO_KEYRING_BASE64_PREFIX: &str = "go-keyring-base64:";
/// How often tern checks for a local `agy` sign-in change while Google is on
/// in CLI mode.
pub const POLL: Duration = Duration::from_secs(2);

/// Where `agy` mirrors or falls back to storing its OAuth token on disk.
pub fn token_file_path(home: &Path, gemini_home: Option<&OsStr>) -> PathBuf {
    let root = match gemini_home.filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".gemini"),
    };
    root.join("antigravity-cli").join("antigravity-oauth-token")
}

/// Why a stored `agy` credential could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    #[error("the credential encoding is invalid")]
    BadEncoding,
    #[error("the credential is not JSON")]
    NotJson,
    #[error("Antigravity CLI is not signed in")]
    SignedOut,
}

/// Decodes a value read from `security find-generic-password -w` or the
/// fallback token file, handling `zalando/go-keyring`'s base64 wrapper.
pub fn decode_keyring_value(raw: &str) -> Result<String, CredentialError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CredentialError::SignedOut);
    }
    if let Some(encoded) = trimmed.strip_prefix(GO_KEYRING_BASE64_PREFIX) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|_| CredentialError::BadEncoding)?;
        return String::from_utf8(bytes).map_err(|_| CredentialError::BadEncoding);
    }
    Ok(trimmed.to_owned())
}

/// Encodes a `StoredToken` JSON string as `zalando/go-keyring` writes it on
/// macOS: plain UTF-8 when single-line printable ASCII, else prefixed base64.
pub fn encode_keyring_value(json: &str) -> String {
    let plain = !json.is_empty()
        && json
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte) && byte != b'\n' && byte != b'\r');
    if plain {
        json.to_owned()
    } else {
        format!(
            "{GO_KEYRING_BASE64_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(json.as_bytes())
        )
    }
}

/// The Google account `agy` is signed in to, read from its `StoredToken`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Stable key for comparing sign-ins: the email when present, else a
    /// non-empty fallback marker.
    pub id: String,
    pub email: Option<String>,
    pub tier: Option<String>,
    pub organization: Option<String>,
}

/// Parses a `StoredToken` from a raw Keychain or token-file value, or `None`
/// when signed out or invalid.
pub fn identity(raw: &str) -> Option<Identity> {
    let json = decode_keyring_value(raw).ok()?;
    let value: Value = serde_json::from_str(&json).ok()?;
    let object = value.as_object()?;
    let token = object.get("token")?.as_object()?;
    let non_empty = |map: &serde_json::Map<String, Value>, key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let has_oauth_token =
        non_empty(token, "refresh_token").is_some() || non_empty(token, "access_token").is_some();
    if !has_oauth_token {
        return None;
    }
    let email = non_empty(object, "id_token_email");
    let tier = non_empty(object, "tier_display_name").or_else(|| non_empty(object, "user_tier"));
    let organization = non_empty(object, "organization_name");
    let id = email
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_else(|| "signed-in".to_owned());
    Some(Identity {
        id,
        email,
        tier,
        organization,
    })
}

/// Watches the local `agy` sign-in account id so tern refreshes its local
/// Google providers when the user signs in or out in a terminal.
#[derive(Debug, Default)]
pub struct SignInWatch {
    seen: Option<Option<String>>,
}

impl SignInWatch {
    /// The account id last observed, or `None` when signed out or unseen.
    pub fn signed_in(&self) -> Option<&str> {
        self.seen.as_ref()?.as_deref()
    }

    /// Records `account` and returns whether it differs from the previous
    /// observation. The first observation only establishes the baseline.
    pub fn changed(&mut self, account: Option<String>) -> bool {
        let changed = self.seen.as_ref().is_some_and(|before| *before != account);
        self.seen = Some(account);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOKEN: &str = r#"{
        "token": { "access_token": "ya29.abc", "refresh_token": "1//xyz" },
        "auth_method": "oauth-personal",
        "id_token_email": "User@Example.com",
        "tier_display_name": "Google AI Pro",
        "organization_name": "Example Org"
    }"#;

    #[test]
    fn token_file_path_respects_gemini_home() {
        let home = Path::new("/Users/me");
        assert_eq!(
            token_file_path(home, None),
            PathBuf::from("/Users/me/.gemini/antigravity-cli/antigravity-oauth-token")
        );
        assert_eq!(
            token_file_path(home, Some(OsStr::new(""))),
            PathBuf::from("/Users/me/.gemini/antigravity-cli/antigravity-oauth-token")
        );
        assert_eq!(
            token_file_path(home, Some(OsStr::new("/tmp/custom-gemini"))),
            PathBuf::from("/tmp/custom-gemini/antigravity-cli/antigravity-oauth-token")
        );
    }

    #[test]
    fn decodes_plain_and_go_keyring_base64_values() {
        let plain = r#"{"token":{"refresh_token":"r1"}}"#;
        assert_eq!(decode_keyring_value(plain).unwrap(), plain);
        let encoded = encode_keyring_value(SAMPLE_TOKEN);
        assert!(encoded.starts_with(GO_KEYRING_BASE64_PREFIX));
        assert_eq!(decode_keyring_value(&encoded).unwrap(), SAMPLE_TOKEN);
        assert_eq!(encode_keyring_value(plain), plain);
        assert_eq!(decode_keyring_value("   "), Err(CredentialError::SignedOut));
        assert_eq!(
            decode_keyring_value("go-keyring-base64:!!!not-base64!!!"),
            Err(CredentialError::BadEncoding)
        );
    }

    #[test]
    fn parses_identity_from_stored_token() {
        let parsed = identity(SAMPLE_TOKEN).unwrap();
        assert_eq!(parsed.id, "user@example.com");
        assert_eq!(parsed.email.as_deref(), Some("User@Example.com"));
        assert_eq!(parsed.tier.as_deref(), Some("Google AI Pro"));
        assert_eq!(parsed.organization.as_deref(), Some("Example Org"));

        let encoded = encode_keyring_value(SAMPLE_TOKEN);
        assert_eq!(identity(&encoded), Some(parsed));

        // Falls back to user_tier when tier_display_name is absent.
        let minimal = r#"{"token":{"access_token":"ya29.only"},"user_tier":"free-tier"}"#;
        let minimal = identity(minimal).unwrap();
        assert_eq!(minimal.id, "signed-in");
        assert_eq!(minimal.email, None);
        assert_eq!(minimal.tier.as_deref(), Some("free-tier"));

        // Metadata without an OAuth token is treated as signed out.
        assert_eq!(
            identity(r#"{"token":{},"id_token_email":"me@example.com"}"#),
            None
        );
        assert_eq!(identity(r#"{"id_token_email":"me@example.com"}"#), None);
        assert_eq!(identity("not json"), None);
    }

    #[test]
    fn sign_in_watch_reports_changes_after_first_look() {
        let mut watch = SignInWatch::default();
        assert_eq!(watch.signed_in(), None);
        assert!(!watch.changed(None));
        assert!(!watch.changed(None));
        assert!(watch.changed(Some("a@example.com".into())));
        assert_eq!(watch.signed_in(), Some("a@example.com"));
        assert!(!watch.changed(Some("a@example.com".into())));
        assert!(watch.changed(Some("b@example.com".into())));
        assert!(watch.changed(None));
        assert_eq!(watch.signed_in(), None);
    }
}
