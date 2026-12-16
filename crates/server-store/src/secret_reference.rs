//! A secret reference in the settings (`{provider, reference}`) as tern reads it: through the
//! secret provider the settings' `secretProviders` names, of which upstream has one kind,
//! 1Password (`packages/secret-provider-onepassword`). Each caller runs `op` with its own
//! bounded process helper, with [`OnePassword::args`].

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// How long a read may take: long enough to reach for a fingerprint reader, short enough not to
/// hang what waits on it (`READ_TIMEOUT`).
pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// The 1Password CLI.
pub const PROGRAM: &str = "op";

/// A reference 1Password reads: the account and the `op://` reference, both checked as
/// upstream's definition checks them, so neither can pass for one of `op`'s options.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OnePassword {
    pub account: String,
    pub reference: String,
}

impl OnePassword {
    /// The reference `value` names, through the provider `providers` (the settings'
    /// `secretProviders`) holds for it; `None` when it is not a reference to a 1Password provider
    /// with a valid account and reference.
    pub fn from_settings(value: &Value, providers: &Value) -> Option<Self> {
        let id = value["provider"].as_str()?.trim();
        let provider = &providers[id];
        let account = provider["config"]["account"].as_str()?;
        let reference = value["reference"].as_str()?.trim();
        static ACCOUNT: LazyLock<Result<Regex, regex::Error>> =
            LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]*\z"));
        static REFERENCE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
            let name = r"[A-Za-z0-9._-](?:[A-Za-z0-9 ._-]*[A-Za-z0-9._-])?";
            Regex::new(&format!(
                r"\Aop://{name}(?:/{name}){{2,3}}(?:\?[a-z-]+=[A-Za-z0-9_-]+)?\z"
            ))
        });
        (provider["kind"] == "one_password"
            && account.len() <= 253
            && reference.len() <= 1024
            && ACCOUNT.as_ref().ok()?.is_match(account)
            && REFERENCE.as_ref().ok()?.is_match(reference))
        .then(|| Self {
            account: account.to_owned(),
            reference: reference.to_owned(),
        })
    }

    /// What [`PROGRAM`] runs with to print the secret. `--cache=false` skips the `op` daemon,
    /// which hangs on prompts a background server cannot show.
    pub fn args(&self) -> [String; 5] {
        [
            "--cache=false".to_owned(),
            "read".to_owned(),
            format!("--account={}", self.account),
            "--no-newline".to_owned(),
            self.reference.clone(),
        ]
    }
}

/// The name the person gave the provider a reference names, or its id when it has none or is
/// gone, as upstream's `SecretResolver.label` reads it.
pub fn provider_label(value: &Value, providers: &Value) -> String {
    let id = value["provider"].as_str().unwrap_or_default();
    providers[id]["label"]
        .as_str()
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or(id)
        .to_owned()
}

/// `SettingsSecretUnresolvedError`'s message: what a person reads when a credential the settings
/// name could not be read.
pub fn unresolved(label: &str) -> String {
    format!(
        "Could not read the credential from the secret provider \"{label}\". Unlock or fix it in Settings, then try again."
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_valid_reference_to_a_1password_provider_reads() {
        let providers = json!({
            "op": { "kind": "one_password", "label": " Work ", "config": { "account": "me.1password.com" } },
            "odd": { "kind": "other", "config": { "account": "me" } },
            "bad": { "kind": "one_password", "config": { "account": "-me" } },
        });
        let reference = |provider: &str, reference: &str| {
            OnePassword::from_settings(
                &json!({ "provider": provider, "reference": reference }),
                &providers,
            )
        };
        let read = reference("op", "op://vault/item/field").unwrap();
        assert_eq!(
            read.args(),
            [
                "--cache=false",
                "read",
                "--account=me.1password.com",
                "--no-newline",
                "op://vault/item/field",
            ]
        );
        assert_eq!(reference("odd", "op://vault/item/field"), None);
        assert_eq!(reference("bad", "op://vault/item/field"), None);
        assert_eq!(reference("op", "op://vault/item"), None);
        assert_eq!(reference("missing", "op://vault/item/field"), None);
        let named = json!({ "provider": "op", "reference": "op://vault/item/field" });
        assert_eq!(provider_label(&named, &providers), "Work");
        let gone = json!({ "provider": "gone", "reference": "op://vault/item/field" });
        assert_eq!(provider_label(&gone, &providers), "gone");
    }
}
