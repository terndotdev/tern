//! What a generic ACP session can do: `AcpProviderCapabilitiesV2` and how the agent's own answer
//! to `initialize` and its session setup narrow it (`negotiatedCapabilities`).

use serde_json::{Value, json};

use super::flavor::Flavor;
use crate::model::find_model_config_option;

/// `AcpProviderCapabilitiesV2`, in the schema's order.
pub(crate) fn acp_provider_capabilities() -> Value {
    json!({
        "sessions": {
            "supportsMultipleProviderThreadsPerSession": false,
            "supportsModelSwitchInSession": false,
            "supportsProviderSwitchingViaHandoff": true,
            "supportsRuntimeModeSwitchInSession": false,
            "pendingRequestsSurviveRestart": false,
        },
        "threads": {
            "canCreateEmptyThread": true,
            "canReadThreadSnapshot": false,
            "canRollbackThread": true,
            "canForkThread": false,
            "canForkFromTurn": false,
            "canForkFromSubagentThread": false,
            "exposesNativeThreadId": true,
        },
        "turns": {
            "exposesNativeTurnId": false,
            "emitsTurnStarted": true,
            "emitsTurnCompleted": true,
            "supportsInterrupt": true,
            "supportsNativeResume": false,
            "supportsActiveSteering": false,
            "supportsSteeringByInterruptRestart": true,
            "supportsQueuedMessages": true,
            "terminalStatusQuality": "strong",
        },
        "streaming": {
            "streamsAssistantText": true,
            "streamsReasoning": true,
            "streamsToolOutput": true,
            "streamsPlanText": false,
            "emitsMessageCompleted": true,
        },
        "tools": {
            "exposesToolItemIds": true,
            "emitsToolStarted": true,
            "emitsToolCompleted": true,
            "emitsToolOutput": true,
            "supportsMcpTools": false,
            "supportsDynamicToolCallbacks": false,
        },
        "approvals": {
            "supportsCommandApproval": true,
            "supportsFileReadApproval": true,
            "supportsFileChangeApproval": true,
            "supportsApplyPatchApproval": false,
            "approvalsHaveNativeRequestIds": false,
            "approvalCallbacksAreLiveOnly": true,
            "approvalsCanOriginateFromSubagents": false,
        },
        "planning": {
            "emitsPlanUpdated": true,
            "emitsTodoList": true,
            "emitsProposedPlan": false,
            "supportsStructuredQuestions": true,
            "planDeltasHaveItemIds": false,
        },
        "subagents": {
            "supportsSubagents": false,
            "exposesSubagentThreadIds": false,
            "emitsSubagentLifecycle": false,
            "canWaitForSubagents": false,
            "canCloseSubagents": false,
            "canForkSubagentThread": false,
        },
        "context": {
            "acceptsSystemContext": false,
            "acceptsDeveloperContext": false,
            "acceptsSyntheticUserContext": true,
            "canGenerateSummaries": true,
            "canConsumeHandoffSummaries": true,
            "supportsDeltaHandoff": true,
            "supportsFullThreadHandoff": true,
            "maxRecommendedHandoffChars": null,
        },
        "checkpointing": {
            "appCanCheckpointFilesystem": true,
            "supportsNestedCheckpointScopes": true,
            "providerCanRollbackConversation": false,
            "providerRollbackReturnsSnapshot": true,
            "providerCanReadConversationSnapshot": false,
        },
        "identity": {
            "nativeThreadIds": "strong",
            "nativeTurnIds": "weak",
            "nativeItemIds": "weak",
            "nativeRequestIds": "weak",
        },
        "runtimePolicy": {
            "enforcement": "client-boundary",
        },
    })
}

/// `readCapabilities`: the flavor's, with whether the agent runs `/goal` itself when the flavor
/// says.
pub(crate) fn read_capabilities(flavor: &dyn Flavor) -> Value {
    let mut capabilities = flavor.capabilities();
    if let Some(goals) = flavor.supports_native_goals() {
        capabilities["turns"]["supportsNativeGoals"] = json!(goals);
    }
    capabilities
}

/// `canSwitchModelInSession`: the session offers a model option or a model list.
pub(crate) fn can_switch_model_in_session(
    config_options: &[Value],
    models: Option<&Value>,
) -> bool {
    find_model_config_option(Some(config_options)).is_some()
        || models.is_some_and(|models| !models.is_null())
}

/// `negotiatedCapabilities` over the flavor's `base`, with no late model option and no fork
/// from a turn; an agent that `steers` takes a prompt mid-turn as a steer.
pub(crate) fn negotiated_capabilities(
    base: Value,
    initialize_result: &Value,
    session_setup_result: &Value,
    steers: bool,
) -> Value {
    let mut capabilities = base;
    let agent = &initialize_result["agentCapabilities"];
    let config_options: Vec<Value> = session_setup_result["configOptions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let can_switch =
        can_switch_model_in_session(&config_options, session_setup_result.get("models"));
    let can_load = agent["loadSession"] == true;
    let can_fork = !agent["sessionCapabilities"]["fork"].is_null();
    capabilities["sessions"]["supportsModelSwitchInSession"] = json!(can_switch);
    capabilities["threads"]["canReadThreadSnapshot"] = json!(can_load);
    capabilities["threads"]["canForkThread"] = json!(can_fork);
    capabilities["threads"]["canForkFromTurn"] = json!(false);
    if steers {
        capabilities["turns"]["supportsActiveSteering"] = json!(true);
    }
    capabilities["tools"]["supportsMcpTools"] = json!(true);
    capabilities["checkpointing"]["providerCanReadConversationSnapshot"] = json!(can_load);
    capabilities
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_answers_open_what_it_offers() {
        let initialize = json!({ "agentCapabilities": { "loadSession": true } });
        let setup = json!({ "models": { "currentModelId": "a", "availableModels": [] } });
        let capabilities =
            negotiated_capabilities(acp_provider_capabilities(), &initialize, &setup, false);
        assert_eq!(
            capabilities["sessions"]["supportsModelSwitchInSession"],
            true
        );
        assert_eq!(capabilities["threads"]["canReadThreadSnapshot"], true);
        assert_eq!(capabilities["threads"]["canForkThread"], false);
        assert_eq!(capabilities["tools"]["supportsMcpTools"], true);
        assert_eq!(
            capabilities["checkpointing"]["providerCanReadConversationSnapshot"],
            true
        );
    }

    #[test]
    fn an_agent_without_load_or_models_keeps_the_defaults() {
        let capabilities =
            negotiated_capabilities(acp_provider_capabilities(), &json!({}), &json!({}), true);
        assert_eq!(
            capabilities["sessions"]["supportsModelSwitchInSession"],
            false
        );
        assert_eq!(capabilities["threads"]["canReadThreadSnapshot"], false);
    }

    #[test]
    fn a_flavor_that_reads_native_goals_says_so() {
        struct Goals;
        impl Flavor for Goals {
            fn supports_native_goals(&self) -> Option<bool> {
                Some(true)
            }
        }
        assert_eq!(
            read_capabilities(&Goals)["turns"]["supportsNativeGoals"],
            true
        );
        assert!(
            read_capabilities(&crate::adapter::flavor::Generic)["turns"]
                .get("supportsNativeGoals")
                .is_none()
        );
    }
}
