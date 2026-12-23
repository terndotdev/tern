//! What a Codex row says (`checkCodexProviderStatus`, `makePendingCodexProvider` and
//! `accountProbeStatus` in `CodexProvider.ts`, `buildServerProvider` and `withInstanceIdentity`
//! in `provider-core`).

use serde_json::{Map, Value, json};

use super::models;
use super::probe::{ProbeSnapshot, RateLimits};
use super::usage;

/// A disabled instance's message.
pub const DISABLED: &str = "Codex is disabled in tern settings.";
const NOT_CHECKED: &str = "Codex provider status has not been checked in this session yet.";

/// The row's identity (`withInstanceIdentity`).
#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub instance_id: String,
    pub display_name: Option<String>,
    pub accent_color: Option<String>,
    pub continuation_key: String,
}

impl Identity {
    /// `draft` as this instance's row.
    pub fn stamp(&self, mut draft: Value) -> Value {
        draft["instanceId"] = json!(self.instance_id);
        draft["driver"] = json!("codex");
        if let Some(name) = &self.display_name {
            draft["displayName"] = json!(name);
        }
        if let Some(color) = &self.accent_color {
            draft["accentColor"] = json!(color);
        }
        draft["continuation"] = json!({ "groupKey": self.continuation_key });
        draft
    }
}

/// What a check found, before it is a row (`ProviderProbeResult`).
pub struct Probe {
    pub installed: bool,
    pub version: Option<String>,
    pub status: &'static str,
    pub auth: Value,
    pub message: Option<String>,
    pub usage_limits: Option<Value>,
}

/// `buildServerProvider` with Codex's presentation.
pub fn build(
    enabled: bool,
    checked_at: &str,
    models: Vec<Value>,
    slash_commands: Vec<Value>,
    skills: Vec<Value>,
    probe: Probe,
) -> Value {
    let mut row = Map::new();
    row.insert("displayName".into(), json!("Codex"));
    row.insert("showInteractionModeToggle".into(), json!(true));
    row.insert("reportsContextWindow".into(), json!(true));
    row.insert("enabled".into(), json!(enabled));
    row.insert("installed".into(), json!(probe.installed));
    row.insert("version".into(), json!(probe.version));
    row.insert(
        "status".into(),
        json!(if enabled { probe.status } else { "disabled" }),
    );
    row.insert("auth".into(), probe.auth);
    row.insert(
        "setup".into(),
        json!({ "canAuthenticate": false, "canInstall": false }),
    );
    row.insert("checkedAt".into(), json!(checked_at));
    if let Some(message) = probe.message.filter(|message| !message.is_empty()) {
        row.insert("message".into(), json!(message));
    }
    row.insert("models".into(), json!(models));
    row.insert("slashCommands".into(), json!(slash_commands));
    row.insert("skills".into(), json!(skills));
    if let Some(limits) = probe.usage_limits {
        row.insert("usageLimits".into(), limits);
    }
    Value::Object(row)
}

/// `makePendingCodexProvider`: the row before the first check, with the custom models only.
pub fn pending(enabled: bool, custom_models: &[Value], checked_at: &str) -> Value {
    build(
        enabled,
        checked_at,
        models::append_custom(Vec::new(), custom_models),
        Vec::new(),
        Vec::new(),
        Probe {
            installed: false,
            version: None,
            status: "warning",
            auth: json!({ "status": "unknown" }),
            message: Some(if enabled { NOT_CHECKED } else { DISABLED }.into()),
            usage_limits: None,
        },
    )
}

/// `codexPlanLabel`.
pub fn plan_label(plan: Option<&str>) -> Option<&'static str> {
    Some(match plan? {
        "free" => "ChatGPT Free Subscription",
        "go" => "ChatGPT Go Subscription",
        "plus" => "ChatGPT Plus Subscription",
        "pro" => "ChatGPT Pro 200 Subscription",
        "prolite" => "ChatGPT Pro 100 Subscription",
        "promax" => "ChatGPT Pro 500 Subscription",
        "self_serve_business_prolite" => "ChatGPT Business Premium Subscription",
        "team" | "self_serve_business_usage_based" | "business" => "ChatGPT Business Subscription",
        "ent26" | "enterprise_cbp_automation" | "enterprise_cbp_usage_based" | "enterprise" => {
            "ChatGPT Enterprise Subscription"
        }
        "edu" | "edu_plus" | "edu_pro" => "ChatGPT Edu Subscription",
        "unknown" => "ChatGPT Subscription",
        _ => return None,
    })
}

/// `codexAccountAuthLabel`: a ChatGPT login is labelled by the plan the usage read names, which
/// asks the backend, before the one its cached token names.
pub fn account_label(account: &Value, usage_plan: Option<&str>) -> Option<&'static str> {
    match account["type"].as_str()? {
        "apiKey" => Some("OpenAI API Key"),
        "amazonBedrock" => Some("Amazon Bedrock"),
        "chatgpt" => usage_plan
            .filter(|plan| *plan != "unknown")
            .and_then(|plan| plan_label(Some(plan)))
            .or_else(|| plan_label(account["planType"].as_str())),
        _ => None,
    }
}

/// The email of a ChatGPT login.
pub fn account_email(account: &Value) -> Option<String> {
    (account["type"] == "chatgpt")
        .then(|| account["email"].as_str().map(str::to_owned))
        .flatten()
}

/// `accountProbeStatus`: the row's status, sign-in and message from `account/read`.
fn account_status(
    snapshot: &ProbeSnapshot,
    codex_home: Option<&str>,
) -> (&'static str, Value, Option<String>) {
    let account = &snapshot.account["account"];
    let read = match &snapshot.rate_limits {
        Some(RateLimits::Read(response)) => Some(response),
        _ => None,
    };
    let usage_plan = read.and_then(|response| response["rateLimits"]["planType"].as_str());
    let mut auth = json!({
        "status": if account.is_object() { "authenticated" } else { "unknown" },
    });
    if let Some(kind) = account["type"].as_str() {
        auth["type"] = json!(kind);
    }
    if let Some(label) = account_label(account, usage_plan) {
        auth["label"] = json!(label);
    }
    if let Some(email) = account_email(account).filter(|email| !email.is_empty()) {
        auth["email"] = json!(email);
    }
    if let Some(workspace) = read
        .and_then(|response| response["accountId"].as_str())
        .map(str::trim)
        .filter(|workspace| !workspace.is_empty())
    {
        auth["workspaceId"] = json!(workspace);
    }
    if account.is_object() {
        return ("ready", auth, None);
    }
    if snapshot.account["requiresOpenaiAuth"] == true {
        let message = match codex_home {
            Some(home) => format!(
                "Codex CLI is not authenticated. Run `codex login` with CODEX_HOME set to {} and try again.",
                Value::String(home.to_owned())
            ),
            None => "Codex CLI is not authenticated. Run `codex login` and try again.".to_owned(),
        };
        return (
            "error",
            json!({ "status": "unauthenticated" }),
            Some(message),
        );
    }
    ("ready", auth, None)
}

/// The commands an answered check lists.
pub fn slash_commands() -> Vec<Value> {
    vec![
        json!({ "name": "compact", "description": "Summarize the conversation and reduce context usage" }),
        json!({ "name": "goal", "description": "Set a goal Codex keeps working toward until it is done",
                "input": { "hint": "Objective, or pause, resume, clear" } }),
        json!({ "name": "feedback", "description": "Send this thread and Codex logs to OpenAI",
                "input": { "hint": "Describe the issue (optional)" } }),
    ]
}

/// How a check's probe ended.
pub enum Outcome {
    /// The executable did not start.
    SpawnFailed,
    /// It started and then failed: why, and the version `codex --version` reports.
    Failed {
        message: String,
        version: Option<String>,
    },
    /// The probe ran out of time.
    TimedOut,
    Answered(Box<ProbeSnapshot>),
}

/// What a check of an existing instance or of a managed one with its sign-in reads.
pub struct CheckInput<'a> {
    pub enabled: bool,
    pub checked_at: &'a str,
    pub binary_path: &'a str,
    pub custom_models: &'a [Value],
    /// `CODEX_HOME` as the instance sets it, for the sign-in message.
    pub codex_home: Option<&'a str>,
    /// A managed instance's sign-in, which stands for what `account/read` says.
    pub managed_auth: Option<&'a Value>,
}

/// `checkCodexProviderStatus` after the probe: the row a check publishes.
pub fn check(input: &CheckInput, outcome: Outcome) -> Value {
    let empty = || models::append_custom(Vec::new(), input.custom_models);
    let failed = |installed: bool, version: Option<String>, message: String| {
        build(
            input.enabled,
            input.checked_at,
            empty(),
            Vec::new(),
            Vec::new(),
            Probe {
                installed,
                version,
                status: "error",
                auth: json!({ "status": "unknown" }),
                message: Some(message),
                usage_limits: None,
            },
        )
    };
    let snapshot = match outcome {
        Outcome::SpawnFailed => {
            let advice = if input.binary_path == "codex" {
                " Installing ChatGPT or Codex desktop may not add codex to PATH."
            } else {
                " Make sure the configured executable exists and can be run."
            };
            return failed(
                false,
                None,
                format!(
                    "Could not start Codex CLI (`{}`). Check Settings → Providers → Codex → Binary path on the server.{advice}",
                    input.binary_path
                ),
            );
        }
        Outcome::Failed { message, version } => {
            return failed(
                true,
                version,
                format!("Codex app-server provider probe failed: {message}."),
            );
        }
        Outcome::TimedOut => {
            return failed(
                true,
                None,
                "Timed out while checking Codex app-server provider status.".into(),
            );
        }
        Outcome::Answered(snapshot) => snapshot,
    };
    let (status, mut auth, message) = match input.managed_auth {
        Some(managed) => ("ready", managed.clone(), None),
        None => account_status(&snapshot, input.codex_home),
    };
    let usage_limits = match &snapshot.rate_limits {
        _ if !snapshot.native_usage && message.is_none() => {
            Some(usage::unavailable(input.checked_at, "unsupported", None))
        }
        Some(RateLimits::Read(response)) => {
            let mut limits = usage::limits(response, input.checked_at);
            if auth["status"] == "authenticated" && auth["email"].is_string() {
                limits["accountVerified"] = json!(true);
            }
            Some(limits)
        }
        other => {
            let failure = match other {
                Some(RateLimits::Failed(failure)) => Some(failure.as_str()),
                _ => None,
            };
            Some(usage::unavailable(
                input.checked_at,
                "probeFailed",
                failure.or(message.as_deref()),
            ))
        }
    };
    if let Some(endpoint) = &snapshot.endpoint {
        auth["endpoint"] = json!(endpoint);
    }
    let mut listed = models::append_custom(
        snapshot.models.clone().unwrap_or_default(),
        input.custom_models,
    );
    models::apply_preferred_default(&mut listed);
    models::apply_configured_service_tier(&mut listed, snapshot.service_tier.as_deref());
    models::apply_configured_cyber_access(
        &mut listed,
        snapshot.daybreak_enabled,
        snapshot.cyber_unavailable,
    );
    let message = message.or_else(|| {
        snapshot
            .models
            .is_none()
            .then(|| "Codex did not return its model catalog in time.".to_owned())
    });
    let mut row = build(
        input.enabled,
        input.checked_at,
        listed,
        slash_commands(),
        snapshot.skills.clone(),
        Probe {
            installed: true,
            version: snapshot.version.clone(),
            status: if snapshot.models.is_none() {
                "warning"
            } else {
                status
            },
            auth,
            message,
            usage_limits: input
                .managed_auth
                .is_none()
                .then_some(usage_limits)
                .flatten(),
        },
    );
    if !snapshot.hooks.is_empty() {
        row["hooks"] = json!(snapshot.hooks);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(custom: &'a [Value]) -> CheckInput<'a> {
        CheckInput {
            enabled: true,
            checked_at: "2026-12-10T00:00:00.000Z",
            binary_path: "codex",
            custom_models: custom,
            codex_home: Some("/home/me/.codex"),
            managed_auth: None,
        }
    }

    fn answered(account: Value) -> ProbeSnapshot {
        ProbeSnapshot {
            account,
            version: Some("0.166.0".into()),
            models: Some(Vec::new()),
            ..ProbeSnapshot::default()
        }
    }

    #[test]
    fn a_failed_probe_says_what_to_do() {
        let custom = [json!("mine")];
        let row = check(&input(&custom), Outcome::SpawnFailed);
        assert_eq!(row["installed"], false);
        assert_eq!(row["status"], "error");
        assert_eq!(row["models"][0]["slug"], "mine");
        assert!(
            row["message"]
                .as_str()
                .unwrap()
                .ends_with("Installing ChatGPT or Codex desktop may not add codex to PATH.")
        );
        let failed = check(
            &input(&custom),
            Outcome::Failed {
                message: "Codex App Server process exited".into(),
                version: Some("0.150.0".into()),
            },
        );
        assert_eq!(
            failed["message"],
            "Codex app-server provider probe failed: Codex App Server process exited."
        );
        assert_eq!(failed["version"], "0.150.0");
        assert_eq!(check(&input(&custom), Outcome::TimedOut)["installed"], true);
        let disabled = pending(false, &custom, "x");
        assert_eq!(disabled["status"], "disabled");
        assert_eq!(disabled["message"], DISABLED);
    }

    #[test]
    fn an_answer_reads_the_login_its_plan_and_its_usage() {
        let mut snapshot = answered(json!({
            "account": { "type": "chatgpt", "email": "me@example.test", "planType": "plus" },
            "requiresOpenaiAuth": true,
        }));
        snapshot.native_usage = true;
        snapshot.rate_limits = Some(RateLimits::Read(json!({
            "rateLimits": { "planType": "pro", "primary": { "usedPercent": 5 } },
            "accountId": " ws-1 ",
        })));
        snapshot.endpoint = Some("http://127.0.0.1:1".into());
        let row = check(&input(&[]), Outcome::Answered(Box::new(snapshot)));
        assert_eq!(row["status"], "ready");
        assert_eq!(
            row["auth"],
            json!({ "status": "authenticated", "type": "chatgpt",
                    "label": "ChatGPT Pro 200 Subscription", "email": "me@example.test",
                    "workspaceId": "ws-1", "endpoint": "http://127.0.0.1:1" })
        );
        assert_eq!(row["usageLimits"]["windows"][0]["usedPercent"], 5);
        assert_eq!(row["slashCommands"][2]["name"], "feedback");
    }

    #[test]
    fn a_signed_out_or_slow_answer_shows_why() {
        let signed_out = check(
            &input(&[]),
            Outcome::Answered(Box::new(answered(
                json!({ "account": null, "requiresOpenaiAuth": true }),
            ))),
        );
        assert_eq!(signed_out["status"], "error");
        assert_eq!(signed_out["auth"], json!({ "status": "unauthenticated" }));
        let message = signed_out["message"].as_str().unwrap();
        assert!(message.ends_with("CODEX_HOME set to \"/home/me/.codex\" and try again."));
        assert_eq!(signed_out["usageLimits"]["unavailable"]["message"], message);

        let mut slow =
            answered(json!({ "account": { "type": "apiKey" }, "requiresOpenaiAuth": true }));
        slow.models = None;
        let row = check(&input(&[]), Outcome::Answered(Box::new(slow)));
        assert_eq!(row["status"], "warning");
        assert_eq!(row["auth"]["label"], "OpenAI API Key");
        assert_eq!(
            row["message"],
            "Codex did not return its model catalog in time."
        );
        assert_eq!(row["usageLimits"]["unavailable"]["reason"], "unsupported");

        let custom_provider = check(
            &input(&[]),
            Outcome::Answered(Box::new(answered(
                json!({ "account": null, "requiresOpenaiAuth": false }),
            ))),
        );
        assert_eq!(custom_provider["status"], "ready");
        assert_eq!(custom_provider["auth"], json!({ "status": "unknown" }));
    }
}
