//! Which of Claude's permission modes a thread's runtime policy runs in, which tools it gets,
//! and whether the SDK's `canUseTool` is installed (`claudeRuntimeQueryPolicyForRuntimePolicy`
//! and the settings that turn modes off, in `ClaudeAdapterV2.ts`).

use serde_json::{Map, Value, json};

/// The tools a read-only sandbox lets Claude use.
pub const READ_ONLY_ALLOWED_TOOLS: [&str; 3] = ["Read", "Glob", "Grep"];

/// `ClaudeRuntimeQueryPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPolicy {
    pub permission_mode: String,
    /// The tools Claude may use, when not all of them.
    pub tools: Option<Vec<String>>,
    /// The tools Claude may use without asking.
    pub allowed_tools: Option<Vec<String>>,
    pub allow_dangerously_skip_permissions: bool,
    /// Whether `canUseTool` is installed, so tern answers what Claude asks.
    pub install_permission_callback: bool,
}

/// Which modes Claude's settings turn off (`ClaudeBypassAvailability`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeAvailability {
    pub bypass_disabled: bool,
    pub auto_disabled: bool,
    /// The settings that turn auto mode off, the broadest when several do
    /// (`ProviderRuntimeModeLimitReason`).
    pub auto_disabled_by: Option<&'static str>,
}

fn text<'a>(policy: &'a Value, name: &str) -> Option<&'a str> {
    policy.get(name).and_then(Value::as_str)
}

/// The sandbox kind, when it is one Claude knows.
pub fn sandbox_kind(policy: &Value) -> Option<&str> {
    text(&policy["sandboxPolicy"], "type").filter(|kind| {
        matches!(
            *kind,
            "dangerFullAccess" | "externalSandbox" | "readOnly" | "workspaceWrite"
        )
    })
}

/// `readOnlyPolicyAllowsGlobalReads`.
fn read_only_allows_global_reads(policy: &Value) -> bool {
    text(&policy["sandboxPolicy"], "type") == Some("readOnly")
        && text(&policy["sandboxPolicy"]["access"], "type") == Some("fullAccess")
}

/// `permissionModeForClaudeRuntimePolicy`.
pub fn permission_mode(policy: &Value) -> &'static str {
    if text(policy, "interactionMode") == Some("plan") {
        return "plan";
    }
    let runtime_mode = text(policy, "runtimeMode");
    match text(policy, "approvalPolicy") {
        Some("never") => {
            return match sandbox_kind(policy) {
                Some("readOnly") => "dontAsk",
                Some("dangerFullAccess" | "externalSandbox") => "bypassPermissions",
                _ => match runtime_mode {
                    Some("approval-required") => "dontAsk",
                    Some("auto-accept-edits") => "acceptEdits",
                    _ => "bypassPermissions",
                },
            };
        }
        Some(_) => return "default",
        None => {}
    }
    match sandbox_kind(policy) {
        Some("readOnly") => return "dontAsk",
        Some("dangerFullAccess") => {
            return if runtime_mode == Some("approval-required") {
                "default"
            } else {
                "bypassPermissions"
            };
        }
        _ => {}
    }
    match runtime_mode {
        Some("approval-required") => "default",
        Some("auto-accept-edits") => "acceptEdits",
        Some("auto") => "auto",
        // `full-access`, and a mode Claude does not know, which upstream's schema refuses.
        _ => "bypassPermissions",
    }
}

/// `claudeRuntimeQueryPolicyForRuntimePolicy`: bypass that Claude's settings turn off runs in
/// auto mode instead, or asks about everything when auto is off too.
pub fn query_policy(policy: &Value, availability: &ModeAvailability) -> QueryPolicy {
    let requested = permission_mode(policy);
    let downgraded = requested == "bypassPermissions" && availability.bypass_disabled;
    let permission_mode = if downgraded {
        if availability.auto_disabled {
            "default"
        } else {
            "auto"
        }
    } else {
        requested
    };
    let read_only_tools = (sandbox_kind(policy) == Some("readOnly"))
        .then(|| READ_ONLY_ALLOWED_TOOLS.map(str::to_owned).to_vec());
    let allowed_tools = read_only_tools
        .clone()
        .filter(|_| read_only_allows_global_reads(policy));
    if permission_mode == "plan" {
        return QueryPolicy {
            permission_mode: permission_mode.to_owned(),
            tools: read_only_tools,
            allowed_tools,
            allow_dangerously_skip_permissions: false,
            // Claude routes Plan mode's writes to the callback even in Auto or Full access.
            install_permission_callback: true,
        };
    }
    // acceptEdits approves edits before the callback, which must ask about everything else. Auto
    // sends back what its review leaves open, and every tool Claude cannot run in Auto.
    let runtime_mode = text(policy, "runtimeMode");
    let install_permission_callback = downgraded
        || permission_mode == "auto"
        || match text(policy, "approvalPolicy") {
            None => matches!(
                runtime_mode,
                Some("approval-required" | "auto-accept-edits")
            ),
            Some(approval) => approval != "never",
        };
    QueryPolicy {
        permission_mode: permission_mode.to_owned(),
        tools: read_only_tools,
        allowed_tools,
        allow_dangerously_skip_permissions: permission_mode == "bypassPermissions",
        install_permission_callback,
    }
}

impl QueryPolicy {
    /// Whether a request the CLI forwards needs a person's decision (`requiresClaudeApproval`):
    /// even under bypass, ask rules, safety checks and a settings fallback reach the callback.
    pub fn requires_approval(&self) -> bool {
        self.install_permission_callback || self.permission_mode == "bypassPermissions"
    }

    /// `claudeRuntimeQueryPolicyKey`, with `allowed_tools` in place of the policy's own when
    /// given.
    fn key(&self, allowed_tools: Option<&[String]>) -> String {
        let mut key = Map::new();
        key.insert("permissionMode".into(), json!(self.permission_mode));
        if let Some(tools) = &self.tools {
            key.insert("tools".into(), json!(tools));
        }
        if let Some(allowed) = allowed_tools.or(self.allowed_tools.as_deref()) {
            key.insert("allowedTools".into(), json!(allowed));
        }
        if self.allow_dangerously_skip_permissions {
            key.insert("allowDangerouslySkipPermissions".into(), json!(true));
        }
        key.insert(
            "installPermissionCallback".into(),
            json!(self.install_permission_callback),
        );
        Value::Object(key).to_string()
    }
}

/// What the thread's MCP session adds to a query (`claudeMcpQueryOverrides`' answer).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpOverrides {
    pub allowed_tools: Option<Vec<String>>,
    pub mcp_servers: Option<Map<String, Value>>,
    pub sdk_settings: Option<Map<String, Value>>,
}

/// `claudeEffectiveQueryPolicyKey`: what two turns must share to run on the same live query.
/// MCP pre-approvals, the servers and the skill switches load when the CLI starts, and so do
/// the thread's folders.
pub fn effective_query_policy_key(
    policy: &QueryPolicy,
    overrides: &McpOverrides,
    workspace: Option<&Value>,
    scratch: bool,
) -> String {
    let mut key = Map::new();
    if let Some(workspace) = workspace {
        key.insert("workspace".into(), workspace.clone());
    }
    if scratch {
        key.insert("scratch".into(), json!(true));
    }
    key.insert(
        "runtimePolicy".into(),
        json!(policy.key(overrides.allowed_tools.as_deref())),
    );
    if let Some(servers) = &overrides.mcp_servers {
        key.insert("mcpServers".into(), Value::Object(servers.clone()));
    }
    if let Some(settings) = &overrides.sdk_settings {
        key.insert("sdkSettings".into(), Value::Object(settings.clone()));
    }
    Value::Object(key).to_string()
}

/// Whether one settings source turns bypass or auto mode off (`claudeBypassAvailability`).
/// Only the value `"disable"` does.
pub fn settings_availability(settings: &Value) -> ModeAvailability {
    let disabled = |value: &Value| value.as_str() == Some("disable");
    ModeAvailability {
        bypass_disabled: disabled(&settings["permissions"]["disableBypassPermissionsMode"]),
        auto_disabled: disabled(&settings["disableAutoMode"])
            || disabled(&settings["permissions"]["disableAutoMode"]),
        auto_disabled_by: None,
    }
}

/// Whether `settings` has the shape upstream's `ClaudeBypassSettings` decodes: an object whose
/// mode keys, where present, are `"disable"` or `false`.
pub fn is_bypass_settings(settings: &Value) -> bool {
    let mode = |value: Option<&Value>| {
        value.is_none_or(|value| value.as_str() == Some("disable") || *value == json!(false))
    };
    let Some(object) = settings.as_object() else {
        return false;
    };
    if !mode(object.get("disableAutoMode")) {
        return false;
    }
    match object.get("permissions") {
        None => true,
        Some(Value::Object(permissions)) => {
            mode(permissions.get("disableBypassPermissionsMode"))
                && mode(permissions.get("disableAutoMode"))
        }
        Some(_) => false,
    }
}

/// `claudeSdkBypassSettings`: the SDK's settings type takes only `"disable"` for the mode keys,
/// so a `false` is left out.
pub fn sdk_bypass_settings(settings: &Map<String, Value>) -> Map<String, Value> {
    let mut out = settings.clone();
    let keep_disable = |map: &mut Map<String, Value>, key: &str| {
        if map.get(key).and_then(Value::as_str) != Some("disable") {
            map.remove(key);
        }
    };
    keep_disable(&mut out, "disableAutoMode");
    if let Some(Value::Object(permissions)) = out.get_mut("permissions") {
        keep_disable(permissions, "disableBypassPermissionsMode");
        keep_disable(permissions, "disableAutoMode");
    }
    out
}

/// `claudeSdkLaunchArgSettings`: `--settings` as the SDK takes it. A shape the bypass schema
/// refuses passes through as it was.
pub fn sdk_launch_arg_settings(settings: Map<String, Value>) -> Map<String, Value> {
    if is_bypass_settings(&Value::Object(settings.clone())) {
        sdk_bypass_settings(&settings)
    } else {
        settings
    }
}

/// The order in which settings explain auto mode being off, broadest first.
const AUTO_DISABLED_BY_ORDER: [&str; 3] = ["managed-settings", "user-settings", "project-settings"];

/// The settings sources upstream's `resolveClaudeModeAvailability` reads, already read: the
/// SDK's resolved settings (`effective` and each source), a custom Claude home's own
/// `settings.json`, the managed `remote-settings.json`, and `--settings`.
#[derive(Debug, Clone, Default)]
pub struct ModeSources<'a> {
    pub effective: &'a Value,
    /// `resolveSettings`' `sources`, each `{source, settings}`.
    pub sources: &'a [Value],
    pub home: &'a Value,
    pub remote: &'a Value,
    pub launch: &'a Value,
}

/// `resolveClaudeModeAvailability` once its sources are read: a mode any source turns off is
/// off, with the broadest reason auto mode is.
pub fn mode_availability(sources: &ModeSources<'_>) -> ModeAvailability {
    let all = [
        sources.effective,
        sources.home,
        sources.remote,
        sources.launch,
    ]
    .map(settings_availability);
    let mut reasons: Vec<&'static str> = Vec::new();
    if settings_availability(sources.remote).auto_disabled {
        reasons.push("managed-settings");
    }
    // tern's own launch arguments and a custom Claude home are the person's, like user settings.
    if [sources.home, sources.launch]
        .iter()
        .any(|source| settings_availability(source).auto_disabled)
    {
        reasons.push("user-settings");
    }
    for source in sources.sources {
        if !settings_availability(&source["settings"]).auto_disabled {
            continue;
        }
        reasons.push(match source["source"].as_str() {
            Some("managed") => "managed-settings",
            Some("user") => "user-settings",
            Some("project" | "local") => "project-settings",
            _ => "settings",
        });
    }
    let auto_disabled = all.iter().any(|source| source.auto_disabled);
    ModeAvailability {
        bypass_disabled: all.iter().any(|source| source.bypass_disabled),
        auto_disabled,
        auto_disabled_by: auto_disabled.then(|| {
            AUTO_DISABLED_BY_ORDER
                .into_iter()
                .find(|reason| reasons.contains(reason))
                .unwrap_or("settings")
        }),
    }
}

/// `claudeAutoModeUnavailableNotice`: what a thread asked for Auto shows when Claude is not
/// running in it. The row shows one line, so the consequence and the reason come first.
pub fn auto_mode_unavailable_notice(reason: Option<&str>) -> String {
    let switch_mode = "Switch this thread to Supervised or Auto-accept edits";
    match reason {
        Some("managed-settings") => format!(
            "Asking about each action: your organization's Claude settings turn auto mode off. {switch_mode}."
        ),
        Some("user-settings") => format!(
            "Asking about each action: your Claude settings turn auto mode off. {switch_mode}, or change the setting."
        ),
        Some("project-settings") => format!(
            "Asking about each action: this project's Claude settings turn auto mode off. {switch_mode}, or change the setting."
        ),
        Some(_) => format!(
            "Asking about each action: Claude's settings turn auto mode off. {switch_mode}, or change the setting."
        ),
        None => format!(
            "Asking about each action: Claude's auto mode is unavailable here, and Claude did not say why. Some models have none. {switch_mode}, or try another model."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(value: Value) -> QueryPolicy {
        query_policy(&value, &ModeAvailability::default())
    }

    #[test]
    fn each_runtime_mode_runs_in_its_permission_mode_with_the_callback_where_tern_asks() {
        let cases = [
            (
                json!({ "runtimeMode": "approval-required" }),
                "default",
                true,
            ),
            (
                json!({ "runtimeMode": "auto-accept-edits" }),
                "acceptEdits",
                true,
            ),
            (json!({ "runtimeMode": "auto" }), "auto", true),
            (
                json!({ "runtimeMode": "full-access" }),
                "bypassPermissions",
                false,
            ),
            (
                json!({ "runtimeMode": "full-access", "interactionMode": "plan" }),
                "plan",
                true,
            ),
            (
                json!({ "runtimeMode": "auto", "approvalPolicy": "never" }),
                "bypassPermissions",
                false,
            ),
            (
                json!({ "runtimeMode": "approval-required", "approvalPolicy": "never" }),
                "dontAsk",
                false,
            ),
            (
                json!({ "runtimeMode": "full-access", "approvalPolicy": "on-request" }),
                "default",
                true,
            ),
            (
                json!({ "runtimeMode": "full-access", "sandboxPolicy": { "type": "readOnly" } }),
                "dontAsk",
                false,
            ),
            (
                json!({ "runtimeMode": "approval-required", "sandboxPolicy": { "type": "dangerFullAccess" } }),
                "default",
                true,
            ),
        ];
        for (input, mode, callback) in cases {
            let policy = policy(input.clone());
            assert_eq!(policy.permission_mode, mode, "{input}");
            assert_eq!(policy.install_permission_callback, callback, "{input}");
            assert_eq!(
                policy.allow_dangerously_skip_permissions,
                mode == "bypassPermissions",
                "{input}"
            );
        }
    }

    #[test]
    fn a_read_only_sandbox_offers_only_reads_and_preapproves_them_with_full_read_access() {
        let limited = policy(
            json!({ "runtimeMode": "full-access", "sandboxPolicy": { "type": "readOnly" } }),
        );
        assert_eq!(
            limited.tools.as_deref(),
            Some(&READ_ONLY_ALLOWED_TOOLS.map(str::to_owned)[..])
        );
        assert_eq!(limited.allowed_tools, None);
        let global = policy(json!({
            "runtimeMode": "full-access",
            "sandboxPolicy": { "type": "readOnly", "access": { "type": "fullAccess" } },
        }));
        assert_eq!(global.allowed_tools, global.tools);
    }

    #[test]
    fn bypass_turned_off_runs_in_auto_or_asks_when_auto_is_off_too() {
        let full = json!({ "runtimeMode": "full-access" });
        let auto = query_policy(
            &full,
            &ModeAvailability {
                bypass_disabled: true,
                ..ModeAvailability::default()
            },
        );
        assert_eq!(
            (
                auto.permission_mode.as_str(),
                auto.install_permission_callback
            ),
            ("auto", true)
        );
        let asks = query_policy(
            &full,
            &ModeAvailability {
                bypass_disabled: true,
                auto_disabled: true,
                auto_disabled_by: None,
            },
        );
        assert_eq!(
            (
                asks.permission_mode.as_str(),
                asks.install_permission_callback
            ),
            ("default", true)
        );
    }

    #[test]
    fn the_broadest_settings_explain_auto_mode_being_off() {
        let off = json!({ "disableAutoMode": "disable" });
        let none = json!({});
        let sources = [
            json!({ "source": "project", "settings": off }),
            json!({ "source": "user", "settings": { "permissions": { "disableAutoMode": "disable" } } }),
        ];
        // The SDK's effective settings hold what each source turned off.
        let availability = mode_availability(&ModeSources {
            effective: &off,
            sources: &sources,
            home: &none,
            remote: &none,
            launch: &json!({ "permissions": { "disableBypassPermissionsMode": "disable" } }),
        });
        assert_eq!(
            availability,
            ModeAvailability {
                bypass_disabled: true,
                auto_disabled: true,
                auto_disabled_by: Some("user-settings"),
            }
        );
        assert!(
            auto_mode_unavailable_notice(availability.auto_disabled_by)
                .starts_with("Asking about each action: your Claude settings turn auto mode off.")
        );
        // `false` counts as on, and the SDK is sent only `"disable"`.
        let settings = json!({ "disableAutoMode": false, "permissions": { "disableAutoMode": "disable", "allow": ["Read"] } });
        assert!(!settings_availability(&json!({ "disableAutoMode": false })).auto_disabled);
        assert_eq!(
            Value::Object(sdk_launch_arg_settings(
                settings.as_object().unwrap().clone()
            )),
            json!({ "permissions": { "disableAutoMode": "disable", "allow": ["Read"] } })
        );
        let odd = json!({ "disableAutoMode": "yes" });
        assert_eq!(
            Value::Object(sdk_launch_arg_settings(odd.as_object().unwrap().clone())),
            odd
        );
    }

    #[test]
    fn a_live_query_is_reused_only_with_the_same_policy_tools_servers_and_folders() {
        let base = policy(json!({ "runtimeMode": "auto" }));
        let key = |overrides: &McpOverrides, workspace: Option<&Value>, scratch: bool| {
            effective_query_policy_key(&base, overrides, workspace, scratch)
        };
        let plain = McpOverrides::default();
        let mcp = McpOverrides {
            allowed_tools: Some(vec!["mcp__tern__*".into()]),
            ..McpOverrides::default()
        };
        assert_eq!(key(&plain, None, false), key(&plain, None, false));
        assert_ne!(key(&plain, None, false), key(&mcp, None, false));
        assert_ne!(
            key(&plain, None, false),
            key(&plain, Some(&json!({ "extraRoots": ["/b"] })), false)
        );
        assert_ne!(key(&plain, None, false), key(&plain, None, true));
    }
}
