//! The scope each RPC needs on an own-mode socket, as upstream's `RpcScopeAuthorization`
//! middleware checks it (`auth/RpcAuthorization.ts`): the method's scope from
//! `RPC_REQUIRED_SCOPES`, recorded in `baseline/rpc-scopes.json` by
//! `scripts/record-own-baseline.ts`, or for the methods own mode serves whose scope
//! depends on the payload, what the payload asks for.
//!
//! Upstream decodes a payload before it checks the scope, so a payload that does not decode
//! fails as such even on a session without the scope; own mode checks the scope first, and
//! either way the call is refused.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};

const ORCHESTRATION_READ: &str = "orchestration:read";
const PREVIEW_OPERATE: &str = "preview:operate";
const ORCHESTRATION_OPERATE: &str = "orchestration:operate";
const SETTINGS_WRITE: &str = "settings:write";
const PROVIDERS_MANAGE: &str = "providers:manage";
const ACCESS_WRITE: &str = "access:write";
const FILESYSTEM_READ: &str = "filesystem:read";
const SOURCE_CONTROL_WRITE: &str = "source-control:write";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recorded {
    methods: HashMap<String, String>,
    required_scope_of: HashMap<String, String>,
}

static RECORDED: LazyLock<Recorded> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the embedded scope tables are immutable and embedded_scopes_decode checks both maps against Recorded"
    )]
    serde_json::from_str(include_str!("baseline/rpc-scopes.json"))
        .expect("the recorded RPC scopes are JSON")
});

/// The first scope `tag` needs with `payload` that `held` lacks. `None` when the session holds
/// them all, or the method is neither in upstream's group nor tern's own, which answers it as an
/// unknown tag.
pub fn missing(tag: &str, payload: Option<&Value>, held: &[String]) -> Option<String> {
    payload
        .and_then(|payload| required(tag, payload))
        .or_else(|| RECORDED.methods.get(tag).map(|scope| vec![scope.clone()]))
        .or_else(|| own(tag).map(|scopes| scopes.iter().map(|&scope| scope.to_owned()).collect()))?
        .into_iter()
        .find(|scope| !held.contains(scope))
}

/// The scopes of a method tern serves that upstream has not: the issues an
/// older app's work board asked for read as a pull request reference does, and the Mac app tab's window is
/// read as a device's state is and driven as a device is opened. Checking a Claude account
/// starts Claude Code in its folder, which may renew its sign-in. An app that shows agents'
/// pages needs what upstream asks of one that operates a preview. The threads agents started read
/// as the shell does. What a workflow run is and would be reads as upstream's runs do, and starting
/// one is acting on it, as are pausing, pinning, renaming and deleting it, giving its steps other
/// agents and saving a schedule that starts them. So is approving a definition, from which runs
/// then start, and saving a draft of one. Removing a worktree it made needs what upstream asks of
/// one that removes any. A provider's global skills are files of the user's own, and changing one
/// changes what its agent is told to do, and may run by itself, in every session: that asks what a
/// hook does. Exports and imports act on every thread, an import brings hooks and global skills
/// too, and the server lets only its own app at them.
fn own(tag: &str) -> Option<&'static [&'static str]> {
    Some(match tag {
        "workBoard.issues"
        | "macApp.status"
        | "tern.threadResources.subscribe"
        | "tern.performance.subscribe"
        | "tern.coordination.subscribe"
        | "workflows.subscribeRun"
        | "workflows.subscribeTriggers"
        | "workflows.subscribeDefinitions"
        | "workflows.readDefinition"
        | "workflows.history"
        | "workflows.plan" => &[ORCHESTRATION_READ],
        "macApp.subscribeAgentRequests"
        | "macApp.share"
        | "macApp.respond"
        | "macApp.control"
        | "workflows.start"
        | "workflows.pause"
        | "workflows.setPinned"
        | "workflows.rename"
        | "workflows.delete"
        | "workflows.setStepAgents"
        | "workflows.retryWithAgents"
        | "workflows.withdraw"
        | "workflows.saveTrigger"
        | "workflows.setTriggerEnabled"
        | "workflows.deleteTrigger"
        | "workflows.saveDraft"
        | "workflows.approveDefinition"
        | "workflows.removeDefinition"
        | "tern.backup.survey"
        | "tern.backup.export"
        | "tern.backup.inspect"
        | "tern.backup.discard"
        | "tern.backup.lastImport" => &[ORCHESTRATION_OPERATE],
        "tern.backup.import" => &[ORCHESTRATION_OPERATE, PROVIDERS_MANAGE],
        "workflows.removeWorktree" => &[SOURCE_CONTROL_WRITE],
        "previewAutomation.subscribeRequests"
        | "previewAutomation.report"
        | "previewAutomation.respond" => &[PREVIEW_OPERATE],
        "server.checkClaudeAccount"
        | "provider.auth.selectAccount"
        | "provider.codex.shadowSupport"
        | "provider.codex.createShadow"
        | "provider.skills.list"
        | "provider.skills.read" => &[PROVIDERS_MANAGE],
        "provider.skills.create" | "provider.skills.update" | "provider.skills.delete" => {
            &[PROVIDERS_MANAGE, ORCHESTRATION_OPERATE]
        }
        _ => return None,
    })
}

/// Whether the scope `tag` needs depends on its payload, which the check then reads.
pub fn reads_payload(tag: &str) -> bool {
    matches!(
        tag,
        "server.updateSettings"
            | "projects.mutate"
            | "assets.createUrl"
            | "orchestration.dispatchCommand"
            | "orchestration.launchThread"
            | "device.list"
    )
}

/// `EnvironmentAuthorizationError` for a missing `permission`.
pub fn refusal(permission: &str) -> Value {
    let scope = RECORDED
        .required_scope_of
        .get(permission)
        .map_or(permission, String::as_str);
    json!({
        "_tag": "EnvironmentAuthorizationError",
        "message": format!("The authenticated token is missing required scope: {permission}."),
        "requiredScope": scope,
        "requiredPermission": permission,
    })
}

/// The scopes of the methods own mode serves whose scope depends on the payload
/// (`requiredScopesForRpcCall`). `None` takes the method's own scope.
fn required(tag: &str, payload: &Value) -> Option<Vec<String>> {
    let scopes = |list: &[&str]| list.iter().map(|&scope| scope.to_owned()).collect();
    match tag {
        "server.updateSettings" => Some(settings_update(payload)),
        "projects.mutate" => Some(project_mutation(payload)),
        "assets.createUrl" => {
            let resource = &payload["resource"];
            let files = matches!(
                resource["_tag"].as_str(),
                Some("workspace-file" | "media-file" | "draft-workspace-file")
            ) || (resource["_tag"] == "native-app-icon"
                && resource["app"]["_tag"] == "app-path");
            Some(scopes(&[if files {
                FILESYSTEM_READ
            } else {
                ORCHESTRATION_READ
            }]))
        }
        // `requiredScopeForDeviceList`: retrying a host or updating a tool can install or restart
        // tools, which a bare inspection never does.
        "device.list" => {
            // JavaScript's truthiness, which upstream's check reads the fields with.
            let truthy = |key: &str| match &payload[key] {
                Value::Null => false,
                Value::Bool(value) => *value,
                Value::String(text) => !text.is_empty(),
                Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
                _ => true,
            };
            let mut required = vec![ORCHESTRATION_READ.to_owned()];
            let inspects = truthy("inspectOnly") && !truthy("updateTool");
            if !inspects && (truthy("retryHostId") || truthy("updateTool")) {
                required.push(ORCHESTRATION_OPERATE.to_owned());
            }
            Some(required)
        }
        "orchestration.dispatchCommand" | "orchestration.launchThread" => {
            let base = RECORDED.methods.get(tag)?.clone();
            let mut required = vec![base];
            if sends_sign_out_prompt(tag, payload) {
                required.push(PROVIDERS_MANAGE.into());
            }
            Some(required)
        }
        _ => None,
    }
}

/// `isProviderSignOutPrompt`: `/logout` with no attachments.
fn is_sign_out(text: Option<&str>, attachments: Option<&Value>) -> bool {
    let empty = attachments
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    empty
        && text
            .is_some_and(|text| tern_server_files::wire::js_trim(text).to_lowercase() == "/logout")
}

/// `sendsProviderSignOutPrompt`.
fn sends_sign_out_prompt(tag: &str, payload: &Value) -> bool {
    if tag == "orchestration.launchThread" {
        let message = &payload["initialMessage"];
        return message.is_object()
            && is_sign_out(message["text"].as_str(), message.get("attachments"));
    }
    match payload["type"].as_str() {
        Some("message.dispatch") => {
            is_sign_out(payload["text"].as_str(), payload.get("attachments"))
        }
        Some("queued-run.edit") => {
            payload.get("attachments").is_some()
                && is_sign_out(payload["text"].as_str(), payload.get("attachments"))
        }
        Some("delegated_task.request") => is_sign_out(payload["task"].as_str(), None),
        Some("subagent.start") => is_sign_out(payload["text"].as_str(), None),
        _ => false,
    }
}

/// `isSecretReference`, and `containsSecretReference` anywhere below.
fn contains_secret_reference(value: &Value) -> bool {
    let Value::Object(object) = value else {
        return match value {
            Value::Array(items) => items.iter().any(contains_secret_reference),
            _ => false,
        };
    };
    let named = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    (named("provider") && named("reference")) || object.values().any(contains_secret_reference)
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_object().into_iter().flat_map(Map::values)
}

/// `requiredScopesForServerSettingsPatch`.
fn settings_patch(patch: &Value) -> Vec<String> {
    let (mut settings, mut providers, mut access, mut hooks) = (false, false, false, false);
    for key in patch.as_object().into_iter().flat_map(Map::keys) {
        match key.as_str() {
            "requireConnectDeviceApproval" | "enablePreviewTunnel" => access = true,
            // tern's own: it lets agents see and drive another app's window, so it is a change
            // of access as well as of settings.
            // So does the other: it lets agents and schedules start what others see, and has it
            // sent without a person confirming it.
            "enableAgentMacAppAccess" | "workflowAutonomy" => (settings, access) = (true, true),
            "providers" | "providerInstances" | "usageLimitSources" | "textGenerators"
            | "secretProviders" | "mcpServers" => providers = true,
            // tern's own: a hook runs any command on this machine in every agent session, so it
            // asks what an MCP server and a project script each ask.
            "customHooks" => (providers, hooks) = (true, true),
            _ => settings = true,
        }
    }
    if contains_secret_reference(patch) {
        providers = true;
    }
    if values(&patch["secretProviders"]).any(Value::is_null) {
        settings = true;
    }
    if values(&patch["projectSettingsOverrides"])
        .any(|entry| values(&entry["mcpServers"]).any(|server| server.get("transport").is_some()))
    {
        providers = true;
    }
    let scripts = patch.get("defaultProjectScripts").is_some()
        || values(&patch["projectScriptOverrides"]).any(|scripts| !scripts.is_null())
        || values(&patch["projectSettingsOverrides"])
            .any(|entry| entry.get("defaultProjectScripts").is_some());
    let mut required = Vec::new();
    if settings || (!providers && !access) {
        required.push(SETTINGS_WRITE.to_owned());
    }
    if providers {
        required.push(PROVIDERS_MANAGE.to_owned());
    }
    if access {
        required.push(ACCESS_WRITE.to_owned());
    }
    if scripts || hooks {
        required.push(ORCHESTRATION_OPERATE.to_owned());
    }
    required
}

/// `requiredScopesForSettingsUpdate`.
fn settings_update(payload: &Value) -> Vec<String> {
    let patch = &payload["patch"];
    let mut required = settings_patch(patch);
    if payload.get("providerInstanceMutation").is_none() {
        return required;
    }
    if patch.as_object().is_none_or(Map::is_empty) {
        return vec![PROVIDERS_MANAGE.to_owned()];
    }
    if !required.iter().any(|scope| scope == PROVIDERS_MANAGE) {
        required.push(PROVIDERS_MANAGE.to_owned());
    }
    required
}

/// `requiredScopesForProjectMutation`.
fn project_mutation(payload: &Value) -> Vec<String> {
    let mut required = vec![ORCHESTRATION_OPERATE.to_owned()];
    if payload["type"] == "project.updateThreadDefaults" {
        required.push(SETTINGS_WRITE.to_owned());
        return required;
    }
    if payload["type"] == "project.delete" || payload.get("scripts").is_none() {
        return required;
    }
    for scope in settings_patch(&json!({ "defaultProjectScripts": payload["scripts"] })) {
        if !required.contains(&scope) {
            required.push(scope);
        }
    }
    required
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_scopes_decode() {
        let scopes: Recorded =
            serde_json::from_str(include_str!("baseline/rpc-scopes.json")).unwrap();
        assert!(!scopes.methods.is_empty());
        assert!(!scopes.required_scope_of.is_empty());
    }

    fn held(scopes: &[&str]) -> Vec<String> {
        scopes.iter().map(|&scope| scope.to_owned()).collect()
    }

    #[test]
    fn shadow_support_and_creation_require_provider_management() {
        for tag in [
            "provider.codex.shadowSupport",
            "provider.codex.createShadow",
        ] {
            for granted in [&[][..], &[SETTINGS_WRITE], &[ORCHESTRATION_READ]] {
                assert_eq!(
                    missing(tag, None, &held(granted)),
                    Some(PROVIDERS_MANAGE.into())
                );
            }
            assert_eq!(missing(tag, None, &held(&[PROVIDERS_MANAGE])), None);
        }
    }

    #[test]
    fn account_selection_requires_provider_management() {
        let tag = "provider.auth.selectAccount";
        assert_eq!(
            missing(tag, None, &held(&[SETTINGS_WRITE])),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(missing(tag, None, &held(&[PROVIDERS_MANAGE])), None);
    }

    #[test]
    fn global_skills_are_read_by_who_manages_providers_and_changed_by_who_also_runs_agents() {
        let everything_else = [
            ORCHESTRATION_READ,
            ORCHESTRATION_OPERATE,
            SETTINGS_WRITE,
            FILESYSTEM_READ,
        ];
        for tag in ["list", "read", "create", "update", "delete"] {
            let tag = format!("provider.skills.{tag}");
            assert_eq!(
                missing(&tag, None, &held(&everything_else)),
                Some(PROVIDERS_MANAGE.into())
            );
        }
        let manager = held(&[PROVIDERS_MANAGE]);
        for tag in ["provider.skills.list", "provider.skills.read"] {
            assert_eq!(missing(tag, None, &manager), None);
        }
        for tag in ["create", "update", "delete"] {
            let tag = format!("provider.skills.{tag}");
            assert_eq!(
                missing(&tag, None, &manager),
                Some(ORCHESTRATION_OPERATE.into())
            );
            let both = held(&[PROVIDERS_MANAGE, ORCHESTRATION_OPERATE]);
            assert_eq!(missing(&tag, None, &both), None);
        }
    }

    #[test]
    fn performance_requires_read_access() {
        let method = "tern.performance.subscribe";
        for mode in ["usage", "pressure"] {
            let payload = serde_json::json!(mode);
            assert_eq!(
                missing(method, Some(&payload), &[]).as_deref(),
                Some(ORCHESTRATION_READ)
            );
            assert_eq!(
                missing(method, Some(&payload), &held(&[ORCHESTRATION_READ])),
                None
            );
        }
    }

    #[test]
    fn the_mac_app_window_is_read_and_driven_with_tern_scopes() {
        let read = held(&[ORCHESTRATION_READ]);
        assert_eq!(missing("macApp.status", None, &read), None);
        for tag in ["macApp.control", "macApp.share", "macApp.respond"] {
            assert_eq!(
                missing(tag, None, &read),
                Some(ORCHESTRATION_OPERATE.into())
            );
        }
        // Letting agents drive another app is a change of access, not only of settings.
        let settings = held(&[SETTINGS_WRITE]);
        let patch = json!({ "patch": { "enableAgentMacAppAccess": true } });
        assert_eq!(
            missing("server.updateSettings", Some(&patch), &settings),
            Some(ACCESS_WRITE.into())
        );
    }

    #[test]
    fn letting_workflows_publish_by_themselves_is_a_change_of_access() {
        let patch = json!({ "patch": { "workflowAutonomy": { "agentsStart": true } } });
        let check = |scopes: &[&str]| missing("server.updateSettings", Some(&patch), &held(scopes));
        // Not for whoever may only start workflows and approve their definitions.
        assert_eq!(
            check(&[ORCHESTRATION_READ, ORCHESTRATION_OPERATE]),
            Some(SETTINGS_WRITE.into())
        );
        assert_eq!(check(&[SETTINGS_WRITE]), Some(ACCESS_WRITE.into()));
        assert_eq!(check(&[SETTINGS_WRITE, ACCESS_WRITE]), None);
    }

    #[test]
    fn a_backup_acts_on_every_thread() {
        let read = held(&[ORCHESTRATION_READ]);
        for tag in [
            "survey",
            "export",
            "inspect",
            "import",
            "discard",
            "lastImport",
        ] {
            let refused = missing(&format!("tern.backup.{tag}"), None, &read);
            assert_eq!(refused, Some(ORCHESTRATION_OPERATE.into()), "{tag}");
        }
        // It replaces the agents' hooks and skills as well.
        let operate = held(&[ORCHESTRATION_OPERATE]);
        assert_eq!(
            missing("tern.backup.import", None, &operate),
            Some(PROVIDERS_MANAGE.into())
        );
    }

    #[test]
    fn workflows_are_read_and_acted_on_with_orchestration_scopes() {
        let read = held(&[ORCHESTRATION_READ]);
        for tag in [
            "subscribe",
            "subscribeRun",
            "subscribeTriggers",
            "subscribeDefinitions",
            "readDefinition",
            "history",
            "plan",
        ] {
            let tag = format!("workflows.{tag}");
            assert_eq!(missing(&tag, None, &[]), Some(ORCHESTRATION_READ.into()));
            assert_eq!(missing(&tag, None, &read), None);
        }
        for tag in [
            "start",
            "pause",
            "resume",
            "setStepAgents",
            "retryWithAgents",
            "cancel",
            "answer",
            "withdraw",
            "saveTrigger",
            "setTriggerEnabled",
            "deleteTrigger",
            "saveDraft",
            "approveDefinition",
            "removeDefinition",
        ] {
            let tag = format!("workflows.{tag}");
            let refused = Some(ORCHESTRATION_OPERATE.into());
            assert_eq!(missing(&tag, None, &read), refused, "{tag}");
        }
        // It deletes a branch and a folder, as `vcs.removeWorktree` does.
        let operates = held(&[ORCHESTRATION_READ, ORCHESTRATION_OPERATE]);
        for tag in ["workflows.removeWorktree", "vcs.removeWorktree"] {
            let refused = Some(SOURCE_CONTROL_WRITE.into());
            assert_eq!(missing(tag, None, &operates), refused, "{tag}");
        }
    }

    #[test]
    fn hooks_need_provider_management_and_orchestration() {
        let patch = json!({ "patch": { "customHooks": { "h": null } } });
        let check = |scopes: &[&str]| missing("server.updateSettings", Some(&patch), &held(scopes));
        assert_eq!(check(&[SETTINGS_WRITE]), Some(PROVIDERS_MANAGE.into()));
        assert_eq!(
            check(&[SETTINGS_WRITE, PROVIDERS_MANAGE]),
            Some(ORCHESTRATION_OPERATE.into())
        );
        assert_eq!(
            check(&[ORCHESTRATION_OPERATE]),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(check(&[PROVIDERS_MANAGE, ORCHESTRATION_OPERATE]), None);
    }

    #[test]
    fn conditional_provider_updates_keep_both_mutation_and_patch_scopes() {
        let mut input = json!({"patch": {}, "providerInstanceMutation": {
            "operation": "allowUsageAccessIfUnchanged", "instanceId": "codex",
            "driver": "codex", "expected": null
        }});
        let check = |payload: &Value, scopes: &[&str]| {
            missing("server.updateSettings", Some(payload), &held(scopes))
        };
        assert_eq!(
            check(&input, &[SETTINGS_WRITE]),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(check(&input, &[PROVIDERS_MANAGE]), None);
        input["patch"]["promptSuggestionsEnabled"] = json!(true);
        assert_eq!(
            check(&input, &[PROVIDERS_MANAGE]),
            Some(SETTINGS_WRITE.into())
        );
        assert_eq!(
            check(&input, &[SETTINGS_WRITE]),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(check(&input, &[SETTINGS_WRITE, PROVIDERS_MANAGE]), None);
    }

    #[test]
    fn payloads_ask_for_the_scopes_upstream_asks_for() {
        let operate = held(&[ORCHESTRATION_READ, ORCHESTRATION_OPERATE]);
        let check = |tag: &str, payload: Value| missing(tag, Some(&payload), &operate);
        assert_eq!(check("server.probe", json!({})), None);
        assert_eq!(
            check(
                "server.updateSettings",
                json!({ "patch": { "mcpServers": {} } })
            ),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(
            check(
                "server.updateSettings",
                json!({ "patch": { "enablePreviewTunnel": true } })
            ),
            Some(ACCESS_WRITE.into())
        );
        assert_eq!(
            check(
                "server.updateSettings",
                json!({ "patch": { "x": { "provider": "op", "reference": "vault/item" } } })
            ),
            Some(SETTINGS_WRITE.into())
        );
        assert_eq!(
            check(
                "projects.mutate",
                json!({ "type": "project.delete", "scripts": [] })
            ),
            None
        );
        let read = held(&[ORCHESTRATION_READ]);
        let defaults = json!({"type": "project.updateThreadDefaults", "defaults": {"defaultRuntimeMode": "full-access"}});
        let project = |scopes: &[String]| missing("projects.mutate", Some(&defaults), scopes);
        assert_eq!(project(&operate), Some(SETTINGS_WRITE.into()));
        assert_eq!(
            project(&held(&[SETTINGS_WRITE])),
            Some(ORCHESTRATION_OPERATE.into())
        );
        assert_eq!(
            project(&held(&[ORCHESTRATION_OPERATE, SETTINGS_WRITE])),
            None
        );
        let device_list = |payload: Value| missing("device.list", Some(&payload), &read);
        assert_eq!(device_list(json!({})), None);
        assert_eq!(
            device_list(json!({ "inspectOnly": true, "retryHostId": "h" })),
            None
        );
        assert_eq!(
            device_list(json!({ "retryHostId": "h" })),
            Some(ORCHESTRATION_OPERATE.into())
        );
        assert_eq!(
            device_list(json!({ "inspectOnly": true, "updateTool": "hub" })),
            Some(ORCHESTRATION_OPERATE.into())
        );
        assert_eq!(
            check(
                "assets.createUrl",
                json!({ "resource": { "_tag": "attachment" } })
            ),
            None
        );
        assert_eq!(
            check(
                "orchestration.dispatchCommand",
                json!({ "type": "message.dispatch", "text": " /LOGOUT ", "attachments": [] })
            ),
            Some(PROVIDERS_MANAGE.into())
        );
        assert_eq!(
            check(
                "orchestration.dispatchCommand",
                json!({ "type": "message.dispatch", "text": "/logout", "attachments": [{}] })
            ),
            None
        );
        // A tag outside upstream's group is answered as unknown, not refused.
        assert_eq!(missing("no.such.method", Some(&json!({})), &[]), None);
        assert_eq!(
            missing("terminal.open", Some(&json!({})), &[]),
            Some("terminal:operate".into())
        );
    }
}
