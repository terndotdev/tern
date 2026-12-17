//! The session's model, options and mode as the thread selects them: `validateModelSelection`,
//! `configureSession` and `readModes`.

use serde_json::{Value, json};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::model::find_model_config_option;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::config::{ConfigValue, WriteOptions};
use tern_server_acp_core::runtime::{AcpRuntime, StartResult};
use tern_server_acp_core::session_config::{
    ACP_EMPTY_OPTION_VALUE, ACP_SESSION_MODE_OPTION_ID, current_option, flatten_select_choices,
};

use super::Session;
use super::state::{NativeBuild, State};

/// `isAcpPlanModeId`: Copilot names modes by URL, such as `...#plan`.
fn is_plan_mode_id(id: &str) -> bool {
    let name = id.rsplit('#').next().unwrap_or(id);
    name == "plan" || name == "architect"
}

/// `isRuntimeModeAbove`: whether `mode` grants the agent more than `ceiling`; no ceiling allows
/// every mode.
fn is_runtime_mode_above(mode: &str, ceiling: Option<&str>) -> bool {
    const RANK: [&str; 4] = [
        "approval-required",
        "auto-accept-edits",
        "auto",
        "full-access",
    ];
    let rank = |mode: &str| RANK.iter().position(|known| *known == mode);
    ceiling.is_some_and(|ceiling| rank(mode) > rank(ceiling))
}

/// The values a select option offers, out of their groups.
fn advertised_values(option: &Value) -> Vec<String> {
    flatten_select_choices(&option["options"])
        .into_iter()
        .filter_map(|choice| choice["value"].as_str().map(str::to_owned))
        .collect()
}

fn is_mode_option(option: &Value) -> bool {
    option["type"] == "select"
        && (option["category"] == "mode" || option["category"] == "collaboration_mode")
}

fn config_value(value: &Value) -> ConfigValue {
    match value {
        Value::Bool(value) => ConfigValue::Bool(*value),
        Value::String(value) => ConfigValue::Text(value.clone()),
        other => ConfigValue::Text(other.to_string()),
    }
}

/// `rejectedModel`: invalid params is the agent refusing the model.
fn rejected_model(model: &str, error: AcpError) -> Failure {
    if error.request_code() == Some(-32602) {
        errors::model_selection(model, error.encode()).into()
    } else {
        error.into()
    }
}

impl Session {
    /// `readModes`: the mode options' values, and the session mode.
    pub(crate) fn read_modes(&self, state: &State) -> Vec<(String, String)> {
        let Some(runtime) = &state.runtime else {
            return Vec::new();
        };
        let mut modes: Vec<(String, String)> = runtime
            .config_options()
            .iter()
            .filter(|option| is_mode_option(option))
            .map(|option| {
                (
                    option["id"].as_str().unwrap_or_default().to_owned(),
                    option["currentValue"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect();
        if let Some(mode_state) = runtime.mode_state()
            && !modes.iter().any(|(id, _)| id == ACP_SESSION_MODE_OPTION_ID)
        {
            modes.push((
                ACP_SESSION_MODE_OPTION_ID.to_owned(),
                mode_state.current_mode_id,
            ));
        }
        modes
    }

    /// `validateModelSelection`.
    pub(crate) fn validate_model_selection(&self, selection: &Value) -> Result<(), Failure> {
        let model = selection["model"].as_str().unwrap_or_default();
        if self.flavor.applies_model_selection()
            || model.is_empty()
            || model == "default"
            || model == "auto"
            || self
                .instance
                .custom_models
                .iter()
                .any(|custom| custom == model)
        {
            return Ok(());
        }
        let state = self.lock();
        let Some(runtime) = &state.runtime else {
            return Ok(());
        };
        let options = runtime.config_options();
        let option = find_model_config_option(Some(&options));
        let available = match option {
            Some(option) if option["type"] == "select" => {
                Some(advertised_values(option).iter().any(|value| value == model))
            }
            _ => state
                .active_setup
                .as_ref()
                .and_then(|setup| {
                    setup.session_setup_result["models"]["availableModels"].as_array()
                })
                .map(|models| models.iter().any(|choice| choice["modelId"] == model)),
        };
        if available == Some(false) {
            return Err(errors::model_selection(
                model,
                AcpError::invalid_params("The requested model is not available in this session.")
                    .encode(),
            )
            .into());
        }
        Ok(())
    }

    /// `configureSession`.
    pub(crate) async fn configure_session(
        &self,
        runtime: &AcpRuntime,
        setup: &StartResult,
        selection: &Value,
        policy: &Value,
    ) -> Result<(), Failure> {
        self.lock().active_selection = None;
        self.validate_model_selection(selection)?;
        let requested = selection["model"].as_str().unwrap_or_default();
        let mut applied: Option<String> = None;
        if self.flavor.applies_model_selection() {
            applied = self
                .flavor
                .apply_model_selection(runtime.clone(), setup.clone(), selection.clone())
                .await
                .map_err(|error| rejected_model(requested, error))?;
        } else if !requested.is_empty() {
            let is_custom = self.instance.custom_models.iter().any(|m| m == requested);
            let options = runtime.config_options();
            let model_option = find_model_config_option(Some(&options)).cloned();
            let models = &setup.session_setup_result["models"];
            match model_option {
                Some(option) if option["type"] == "select" => {
                    if is_custom || advertised_values(&option).iter().any(|v| v == requested) {
                        let id = option["id"].as_str().unwrap_or_default();
                        runtime
                            .set_config_option(
                                id,
                                ConfigValue::Text(requested.to_owned()),
                                WriteOptions::default(),
                            )
                            .await
                            .map_err(|error| rejected_model(requested, error))?;
                        applied = Some(requested.to_owned());
                    }
                }
                _ if !models.is_null()
                    && (is_custom
                        || models["availableModels"]
                            .as_array()
                            .is_some_and(|all| all.iter().any(|m| m["modelId"] == requested))) =>
                {
                    if models["currentModelId"] != requested {
                        runtime
                            .set_session_model(requested, None)
                            .await
                            .map_err(|error| rejected_model(requested, error))?;
                    }
                    applied = Some(requested.to_owned());
                }
                _ => {}
            }
        }
        if let Some(applied) = applied {
            let mut state = self.lock();
            if let Some(setup) = state.active_setup.as_mut() {
                let models = &mut setup.session_setup_result["models"];
                if !models.is_null() && models["currentModelId"] != applied.as_str() {
                    models["currentModelId"] = json!(applied);
                }
            }
        }
        let options = runtime.config_options();
        // A picked mode applies only when the flavor places it within the bound: an unknown mode
        // could be the agent's own skip-approval mode. Modes known to be permission levels are
        // also bounded by the thread's runtime mode, so model options cannot widen it.
        let runtime_mode = policy["runtimeMode"].as_str().unwrap_or("full-access");
        let max_runtime_mode = policy["maxRuntimeMode"].as_str();
        let ceiling = if !self.flavor.maps_session_modes()
            || is_runtime_mode_above(runtime_mode, max_runtime_mode)
        {
            max_runtime_mode
        } else {
            Some(runtime_mode)
        };
        let is_mode_choice = |id: &str| {
            id == ACP_SESSION_MODE_OPTION_ID
                || options
                    .iter()
                    .any(|option| option["id"] == id && is_mode_option_category(option))
        };
        let within_ceiling = |id: &str, value: &Value| match ceiling {
            None | Some("full-access") => true,
            Some(_) if !is_mode_choice(id) => true,
            Some(_) => value
                .as_str()
                .and_then(|mode| self.flavor.runtime_mode_for_session_mode(mode))
                .is_some_and(|granted| !is_runtime_mode_above(granted, ceiling)),
        };
        let selections: Vec<(String, Value)> = selection["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let id = current_option(option["id"].as_str()?).to_owned();
                if !within_ceiling(&id, &option["value"]) {
                    return None;
                }
                let value = if option["value"].as_str().map(current_option)
                    == Some(ACP_EMPTY_OPTION_VALUE)
                {
                    json!("")
                } else {
                    option["value"].clone()
                };
                Some((id, value))
            })
            .collect();
        let has_native_mode_option = options
            .iter()
            .any(|option| option["id"] == ACP_SESSION_MODE_OPTION_ID);
        let mode_selection = if has_native_mode_option {
            None
        } else {
            selections
                .iter()
                .find(|(id, _)| id == ACP_SESSION_MODE_OPTION_ID)
                .cloned()
        };
        for (id, value) in &selections {
            if (!has_native_mode_option && id == ACP_SESSION_MODE_OPTION_ID)
                || !options.iter().any(|option| option["id"] == id.as_str())
            {
                continue;
            }
            let option = options.iter().find(|option| option["id"] == id.as_str());
            if let (Some(option), Some(text)) = (option, value.as_str())
                && option["type"] == "select"
                && !advertised_values(option).iter().any(|v| v == text)
            {
                continue;
            }
            match runtime
                .set_config_option(id, config_value(value), WriteOptions::default())
                .await
            {
                Ok(_) => {}
                Err(error) if error.request_code() == Some(-32602) => {
                    tracing::warn!(option = id.as_str(), %error, "the ACP session refused a configuration value");
                }
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(mode) = self.flavor.session_mode_for_policy(policy) {
            runtime.set_mode(&mode).await?;
        }
        if let (Some((_, Value::String(mode))), Some(mode_state)) =
            (&mode_selection, runtime.mode_state())
            && mode_state.available_modes.iter().any(|m| &m.id == mode)
            && &mode_state.current_mode_id != mode
        {
            runtime.set_mode(mode).await?;
        }
        self.configure_plan_mode(runtime, setup, policy).await?;
        self.validate_model_selection(selection)?;
        let mut state = self.lock();
        state.configured_modes = self.read_modes(&state);
        state.configured_runtime_mode = policy["runtimeMode"].as_str().map(str::to_owned);
        Ok(())
    }

    /// The plan interaction mode: the agent's plan mode while it is on, and the build
    /// configuration it left back once it is off.
    async fn configure_plan_mode(
        &self,
        runtime: &AcpRuntime,
        setup: &StartResult,
        policy: &Value,
    ) -> Result<(), Failure> {
        let mode_state = runtime.mode_state();
        let plan_options: Vec<Value> = runtime
            .config_options()
            .into_iter()
            .filter(is_mode_option)
            .collect();
        if policy["interactionMode"] == "plan" {
            {
                let mut state = self.lock();
                state
                    .native_build_configuration
                    .entry(setup.session_id.clone())
                    .or_insert_with(|| NativeBuild {
                        mode_id: mode_state
                            .as_ref()
                            .map(|modes| modes.current_mode_id.clone()),
                        options: plan_options
                            .iter()
                            .map(|option| {
                                (
                                    option["id"].as_str().unwrap_or_default().to_owned(),
                                    option["currentValue"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                )
                            })
                            .collect(),
                    });
            }
            if let Some(modes) = &mode_state
                && let Some(plan) = modes
                    .available_modes
                    .iter()
                    .find(|m| is_plan_mode_id(&m.id))
                && modes.current_mode_id != plan.id
            {
                runtime.set_mode(&plan.id).await?;
            }
            for option in &plan_options {
                if let Some(requested) = advertised_values(option)
                    .into_iter()
                    .find(|value| is_plan_mode_id(value))
                    && option["currentValue"] != requested.as_str()
                {
                    let id = option["id"].as_str().unwrap_or_default();
                    runtime
                        .set_config_option(
                            id,
                            ConfigValue::Text(requested),
                            WriteOptions::default(),
                        )
                        .await?;
                }
            }
            return Ok(());
        }
        let saved = self
            .lock()
            .native_build_configuration
            .get(&setup.session_id)
            .cloned();
        let Some(saved) = saved else {
            return Ok(());
        };
        if let (Some(mode_id), Some(modes)) = (&saved.mode_id, &mode_state)
            && &modes.current_mode_id != mode_id
            && modes.available_modes.iter().any(|m| &m.id == mode_id)
        {
            runtime.set_mode(mode_id).await?;
        }
        for (id, value) in &saved.options {
            let Some(option) = plan_options
                .iter()
                .find(|option| option["id"] == id.as_str())
            else {
                continue;
            };
            if option["currentValue"] != value.as_str()
                && advertised_values(option).iter().any(|v| v == value)
            {
                runtime
                    .set_config_option(
                        id,
                        ConfigValue::Text(value.clone()),
                        WriteOptions::default(),
                    )
                    .await?;
            }
        }
        self.lock()
            .native_build_configuration
            .remove(&setup.session_id);
        Ok(())
    }
}

fn is_mode_option_category(option: &Value) -> bool {
    option["category"] == "mode" || option["category"] == "collaboration_mode"
}
