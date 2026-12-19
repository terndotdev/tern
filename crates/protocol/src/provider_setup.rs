//! Installing a provider and signing it in through the server, as the
//! provider settings do.
//!
//! Ported from `upstream/packages/contracts/src/providerSetup.ts` and the
//! `provider.auth.*` and `provider.install.*` methods in `rpc.ts`. Only the
//! fields tern reads are here.

use serde::{Deserialize, Serialize};

/// Answers a [`CodexShadowSupport`]. This read never creates an instance.
pub const CODEX_SHADOW_SUPPORT: &str = "provider.codex.shadowSupport";
/// Takes a [`CreateShadowInput`] and returns a [`CreatedShadow`].
pub const CODEX_CREATE_SHADOW: &str = "provider.codex.createShadow";

/// Offer creation only after an affirmative reply from the current server.
/// A missing method or a denial must never fall back to editing settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct CodexShadowSupport {
    pub supported: bool,
}

/// The server chooses both the instance ID and its private Codex home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateShadowInput {
    /// A label for display only.
    pub display_name: String,
    /// Generate one UUID per creation and reuse it for retries on the same
    /// server. Reusing a key for a different request must fail.
    pub idempotency_key: String,
}

/// The opaque server-issued ID, unchanged when a lost reply is retried.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedShadow {
    #[serde(deserialize_with = "issued_instance_id")]
    pub instance_id: String,
}

fn issued_instance_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    if id.trim().is_empty() {
        return Err(serde::de::Error::custom("missing Codex instance ID"));
    }
    Ok(id)
}

/// Takes a [`AuthStartInput`] and returns an [`AuthState`].
pub const AUTH_START: &str = "provider.auth.start";
/// Takes an [`AuthRespondInput`] and returns an [`AuthState`].
pub const AUTH_RESPOND: &str = "provider.auth.respond";
/// Takes a [`FlowInput`] and returns an [`AuthState`].
pub const AUTH_CANCEL: &str = "provider.auth.cancel";
/// Takes an [`AuthRemoveMethodInput`] and returns an [`AuthState`].
pub const AUTH_REMOVE_METHOD: &str = "provider.auth.removeMethod";
/// Takes an [`AuthSelectAccountInput`] and returns an [`AuthState`].
pub const AUTH_SELECT_ACCOUNT: &str = "provider.auth.selectAccount";
/// Takes a [`SetupInput`] and returns an [`AuthState`].
pub const AUTH_LOGOUT: &str = "provider.auth.logout";
/// Takes a [`SetupInput`] and streams [`AuthState`]s, starting with the one
/// now.
pub const AUTH_SUBSCRIBE: &str = "provider.auth.subscribe";

/// Takes a [`SetupInput`] and returns an [`InstallState`].
pub const INSTALL_START: &str = "provider.install.start";
/// Takes an [`InstallCancelInput`] and returns an [`InstallState`].
pub const INSTALL_CANCEL: &str = "provider.install.cancel";
/// Takes a [`SetupInput`] and returns an [`InstallState`].
pub const INSTALL_REMOVE: &str = "provider.install.remove";
/// Takes a [`SetupInput`] and streams [`InstallState`]s, starting with the
/// one now.
pub const INSTALL_SUBSCRIBE: &str = "provider.install.subscribe";

/// Names the provider instance a setup call is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupInput {
    pub instance_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStartInput {
    pub instance_id: String,
    /// One of the state's [`AuthMethod`]s, else the provider's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
}

/// Names one sign-in flow of an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowInput {
    pub instance_id: String,
    pub flow_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRemoveMethodInput {
    pub instance_id: String,
    pub method_id: String,
}

/// Selects a saved registration on the instance that listed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSelectAccountInput {
    pub instance_id: String,
    /// The opaque ID from [`SavedAccount`]. The server checks it again.
    pub method_id: String,
}

/// An answer to the step a sign-in waits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRespondInput {
    pub instance_id: String,
    pub flow_id: String,
    pub interaction_id: String,
    pub response: AuthResponse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AuthResponse {
    /// Agrees to open, or declines, a page that asks for consent first.
    Browser { action: BrowserAction },
    /// Text typed into the sign-in's terminal, at most 4,096 characters.
    Terminal { data: String },
    /// The fields a credentials step asked for, by name.
    Credentials {
        values: serde_json::Map<String, serde_json::Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserAction {
    Accept,
    Decline,
}

/// Where an instance's sign-in is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthState {
    pub instance_id: String,
    pub phase: AuthPhase,
    #[serde(default)]
    pub flow_id: Option<String>,
    /// The page to sign in on, for a flow that does not name it in its
    /// interaction.
    #[serde(default)]
    pub authorization_url: Option<String>,
    /// What went wrong, or what the flow is doing, in the server's words.
    #[serde(default)]
    pub message: Option<String>,
    /// The ways to sign in, such as accounts saved before. `None` until the
    /// provider listed them.
    #[serde(default, deserialize_with = "known_methods")]
    pub methods: Option<Vec<AuthMethod>>,
    /// All saved registrations in display order, independent of the capped
    /// sign-in methods. Offer selection only when the server supplies this
    /// list. An empty list means it supports selection but has no accounts.
    #[serde(default)]
    pub accounts: Option<Vec<SavedAccount>>,
    /// The step the flow waits on.
    #[serde(default, deserialize_with = "lenient_interaction")]
    pub interaction: Option<AuthInteraction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthPhase {
    Idle,
    Starting,
    Waiting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl AuthPhase {
    /// Whether a flow is under way.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Waiting | Self::Verifying)
    }
}

/// Display information for a registration. Credentials stay on the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedAccount {
    pub method_id: String,
    pub display_name: String,
    /// The account in use, independent of the last sign-in hint.
    pub active: bool,
    /// Whether the user can select this account without signing in again.
    pub can_select: bool,
}

/// One way to sign in, such as a ChatGPT account saved before.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub account_email: Option<String>,
    #[serde(default)]
    pub can_remove: Option<bool>,
    #[serde(default)]
    pub description: Option<String>,
}

/// The step a sign-in waits on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AuthInteraction {
    /// A page to open, after the user agrees when `requires_consent`.
    #[serde(rename_all = "camelCase")]
    Browser {
        id: String,
        url: String,
        #[serde(default)]
        requires_consent: bool,
    },
    /// A page to open and a code to enter on it.
    #[serde(rename_all = "camelCase")]
    DeviceCode {
        id: String,
        url: String,
        user_code: String,
    },
    /// The provider's own sign-in, running in a terminal on the server.
    Terminal { id: String, output: String },
    /// Fields to fill in, such as an API key.
    Credentials {
        id: String,
        fields: Vec<CredentialField>,
    },
}

impl AuthInteraction {
    pub fn id(&self) -> &str {
        match self {
            Self::Browser { id, .. }
            | Self::DeviceCode { id, .. }
            | Self::Terminal { id, .. }
            | Self::Credentials { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CredentialField {
    pub name: String,
    pub label: String,
    pub secret: bool,
}

/// Drops sign-in methods tern cannot read rather than the whole state, as
/// upstream's `ForwardCompatibleArray`.
fn known_methods<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<AuthMethod>>, D::Error> {
    let raw = Option::<Vec<serde_json::Value>>::deserialize(deserializer)?;
    Ok(raw.map(|methods| {
        methods
            .into_iter()
            .filter_map(|method| serde_json::from_value(method).ok())
            .collect()
    }))
}

/// A step of a kind a newer server added reads as none.
fn lenient_interaction<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AuthInteraction>, D::Error> {
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw.and_then(|value| serde_json::from_value(value).ok()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallCancelInput {
    pub instance_id: String,
    pub operation_id: String,
}

/// Where the server's own copy of a provider's runtime is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    #[serde(default)]
    pub operation_id: Option<String>,
    pub phase: InstallPhase,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    /// The version an install would get.
    #[serde(default)]
    pub version: Option<String>,
    /// The version installed now, `None` when there is none.
    #[serde(default)]
    pub installed_version: Option<String>,
    /// `Some("local")` when the server runs a copy found on the computer
    /// rather than one it installed.
    #[serde(default)]
    pub source: Option<String>,
    /// Whether the server can delete the runtime it downloaded.
    #[serde(default)]
    pub can_remove: bool,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallPhase {
    Idle,
    Downloading,
    Extracting,
    Verifying,
    Succeeded,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl InstallPhase {
    /// Whether an install is under way.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Downloading | Self::Extracting | Self::Verifying)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shadow_support_requires_an_explicit_server_answer() {
        assert_eq!(CODEX_SHADOW_SUPPORT, "provider.codex.shadowSupport");
        for supported in [true, false] {
            let reply = serde_json::from_value::<CodexShadowSupport>(json!({
                "supported": supported
            }))
            .unwrap();
            assert_eq!(reply.supported, supported);
        }
        for reply in [
            json!(null),
            json!({}),
            json!({"supported":"true"}),
            json!({"error":"unknown method"}),
            json!({"_tag":"EnvironmentAuthorizationError"}),
            json!({"instanceId":"codex","phase":"idle","methods":[]}),
        ] {
            assert!(serde_json::from_value::<CodexShadowSupport>(reply).is_err());
        }
    }

    #[test]
    fn shadow_creation_sends_only_the_label_and_a_stable_retry_key() {
        assert_eq!(CODEX_CREATE_SHADOW, "provider.codex.createShadow");
        let input = CreateShadowInput {
            display_name: "Work".into(),
            idempotency_key: "f3db0c24-7527-47a1-8481-8f629094554f".into(),
        };
        let retry = input.clone();
        let sent = serde_json::to_value(input).unwrap();
        assert_eq!(
            sent,
            json!({
                "displayName":"Work",
                "idempotencyKey":"f3db0c24-7527-47a1-8481-8f629094554f"
            })
        );
        assert_eq!(serde_json::to_value(retry).unwrap(), sent);
    }

    #[test]
    fn shadow_creation_requires_the_issued_instance_id() {
        let created =
            serde_json::from_value::<CreatedShadow>(json!({"instanceId":"codex_work"})).unwrap();
        assert_eq!(created.instance_id, "codex_work");
        for reply in [
            json!({}),
            json!({"supported":true}),
            json!({"error":"permission denied"}),
            json!({"instanceId":null}),
            json!({"instanceId":"  "}),
            json!({"instanceId":42}),
        ] {
            assert!(serde_json::from_value::<CreatedShadow>(reply).is_err());
        }
    }

    #[test]
    fn selection_sends_only_the_instance_and_registration_ids() {
        let input = AuthSelectAccountInput {
            instance_id: "work".into(),
            method_id: "chatgpt-profile:oaiapp_example".into(),
        };
        assert_eq!(AUTH_SELECT_ACCOUNT, "provider.auth.selectAccount");
        assert_eq!(
            serde_json::to_value(input).unwrap(),
            json!({
                "instanceId": "work", "methodId": "chatgpt-profile:oaiapp_example"
            })
        );
    }

    #[test]
    fn an_older_server_does_not_offer_selection_even_with_sign_in_methods() {
        let mut frame = json!({
            "instanceId":"work", "phase":"idle",
            "methods":[{"id":"chatgpt","name":"Sign in"}]
        });
        let old: AuthState = serde_json::from_value(frame.clone()).unwrap();
        assert_eq!(old.accounts, None);
        frame["accounts"] = json!([]);
        let empty: AuthState = serde_json::from_value(frame).unwrap();
        assert_eq!(empty.accounts, Some(vec![]));
        assert_eq!(old.methods, empty.methods);
    }

    #[test]
    fn saved_accounts_keep_their_order_and_identity_beyond_the_sign_in_list() {
        let accounts: Vec<_> = (1..=31)
            .map(|n| {
                json!({
                    "methodId": format!("chatgpt-profile:oaiapp_{n}"),
                    "displayName": "same@example.test",
                    "active": n == 31,
                    "canSelect": n != 2
                })
            })
            .collect();
        let frame = json!({
            "instanceId":"work", "phase":"idle",
            "methods":[{"id":"chatgpt","name":"Sign in"}],
            "accounts": accounts
        });
        // The fields an older client reads still decode from the new frame.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PreviousState {
            instance_id: String,
            phase: AuthPhase,
            methods: Option<Vec<AuthMethod>>,
        }
        let previous: PreviousState = serde_json::from_value(frame.clone()).unwrap();
        let current: AuthState = serde_json::from_value(frame).unwrap();
        assert_eq!(previous.instance_id, current.instance_id);
        assert_eq!(previous.phase, current.phase);
        assert_eq!(previous.methods, current.methods);
        let listed = current.accounts.unwrap();
        assert_eq!(listed.len(), 31);
        for (n, account) in (1..).zip(listed) {
            assert_eq!(account.method_id, format!("chatgpt-profile:oaiapp_{n}"));
            assert_eq!(account.display_name, "same@example.test");
            assert_eq!(account.active, n == 31);
            assert_eq!(account.can_select, n != 2);
        }
    }
}
