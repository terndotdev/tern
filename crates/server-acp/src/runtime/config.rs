//! The session's configuration (`setConfigOption`, `setMode`, `setSessionModel`, `setModel` in
//! `AcpSessionRuntime.ts`): a write the option does not allow is refused before it is sent, a
//! write that changes nothing is not sent, and an update the agent pushed while a write was in
//! flight wins over the write's answer.

use serde_json::{Value, json};

use super::{AcpRuntime, empty, start::setup_config_options};
use crate::model;
use crate::model::js::js_trim;
use crate::rpc::AcpError;

/// A configuration value: a select's choice or a boolean.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigValue {
    Text(String),
    Bool(bool),
}

impl ConfigValue {
    fn json(&self) -> Value {
        match self {
            Self::Text(text) => json!(text),
            Self::Bool(value) => json!(value),
        }
    }
}

/// How a write treats the value it sends.
#[derive(Debug, Clone, Copy, Default)]
pub struct WriteOptions {
    /// The agent judges values the option does not list, such as a custom model.
    pub allow_unlisted_value: bool,
    /// Sends the write even when the option already holds the value.
    pub resend_current_value: bool,
}

impl AcpRuntime {
    /// `setConfigOption`.
    pub async fn set_config_option(
        &self,
        config_id: &str,
        value: ConfigValue,
        options: WriteOptions,
    ) -> Result<Value, AcpError> {
        self.write_config_option(Some(config_id), value, options)
            .await
    }

    async fn write_config_option(
        &self,
        config_id: Option<&str>,
        value: ConfigValue,
        options: WriteOptions,
    ) -> Result<Value, AcpError> {
        let inner = self.inner();
        inner.ensure_connected()?;
        let (started, config_options, updates_before) = {
            let state = inner.lock();
            let started = state
                .started
                .clone()
                .ok_or_else(|| AcpError::transport("ACP session runtime has not been started"))?;
            (
                started,
                inner.config_options.borrow().clone(),
                state.config_option_updates,
            )
        };
        let config_id = config_id.unwrap_or_else(|| {
            model::find_model_config_option(Some(&config_options))
                .or_else(|| {
                    model::find_session_config_option(Some(&config_options), "model")
                        .filter(|option| option["type"] == "select")
                })
                .and_then(|option| option["id"].as_str())
                .map(js_trim)
                .or(started.model_config_id.as_deref())
                .unwrap_or("model")
        });
        self.validate_config_option_value(
            &config_options,
            config_id,
            &value,
            options.allow_unlisted_value,
        )?;
        if let Some(existing) = model::find_session_config_option(Some(&config_options), config_id)
            && !options.resend_current_value
            && current_value_matches(existing, &value)
        {
            return Ok(json!({ "configOptions": config_options }));
        }
        let payload = match &value {
            ConfigValue::Bool(value) => json!({
                "sessionId": started.session_id,
                "configId": config_id,
                "type": "boolean",
                "value": value,
            }),
            ConfigValue::Text(value) => json!({
                "sessionId": started.session_id,
                "configId": config_id,
                "value": value,
            }),
        };
        let response = inner
            .session_write("session/set_config_option", payload)
            .await?;
        // An update the agent pushed while the write was in flight is newer than its answer.
        let mut state = inner.lock();
        if state.config_option_updates == updates_before {
            let config_options = setup_config_options(&response);
            // As a pushed update does, so a later `set_mode` sees the mode this write chose.
            if let Some(modes) =
                model::parse_session_mode_state(&json!({ "configOptions": config_options }))
            {
                state.mode_state = Some(modes);
            }
            inner.config_options.send_replace(config_options);
            let _ = inner.events.send(super::RuntimeEvent::Parsed(
                model::AcpParsedSessionEvent::ConfigOptionsUpdated {
                    config_options: setup_config_options(&response),
                    raw_payload: response.clone(),
                },
            ));
        }
        Ok(response)
    }

    /// `validateConfigOptionValue`.
    fn validate_config_option_value(
        &self,
        config_options: &[Value],
        config_id: &str,
        value: &ConfigValue,
        allow_unlisted_value: bool,
    ) -> Result<(), AcpError> {
        let Some(option) = model::find_session_config_option(Some(config_options), config_id)
        else {
            return Ok(());
        };
        let id = option["id"].as_str().unwrap_or_default();
        let shown = serde_json::to_string(&value.json()).unwrap_or_default();
        let invalid = |reason: String, data: Value| AcpError::Request {
            code: -32602,
            message: format!("Invalid value {shown} for session config option \"{id}\": {reason}"),
            data: Some(Box::new(data)),
            method: None,
        };
        if option["type"] == "boolean" {
            return match value {
                ConfigValue::Bool(_) => Ok(()),
                ConfigValue::Text(_) => Err(invalid(
                    "expected boolean".into(),
                    json!({ "configId": id, "expectedType": "boolean", "receivedValue": value.json() }),
                )),
            };
        }
        let ConfigValue::Text(text) = value else {
            return Err(invalid(
                "expected string".into(),
                json!({ "configId": id, "expectedType": "string", "receivedValue": value.json() }),
            ));
        };
        let allowed = model::collect_session_config_option_values(option);
        if allow_unlisted_value || allowed.iter().any(|allowed| allowed == text) {
            return Ok(());
        }
        let is_model_option = model::find_model_config_option(Some(config_options))
            .is_some_and(|model_option| model_option["id"] == option["id"]);
        if is_model_option && self.inner().options.custom_models.contains(text) {
            return Ok(());
        }
        Err(invalid(
            format!("expected one of {}", allowed.join(", ")),
            json!({ "configId": id, "allowedValues": allowed, "receivedValue": text }),
        ))
    }

    /// `setMode`: the session's `category: "mode"` option, or `session/set_mode` for an agent
    /// that only advertises modes.
    pub async fn set_mode(&self, mode_id: &str) -> Result<Value, AcpError> {
        let inner = self.inner();
        let mode_state = inner.lock().mode_state.clone();
        let mapped = inner
            .options
            .hooks
            .session_mode
            .as_ref()
            .map(|map| map(mode_id, mode_state.as_ref()));
        let mode_id = mapped.as_deref().unwrap_or(mode_id);
        if mode_state
            .as_ref()
            .is_some_and(|modes| modes.current_mode_id == mode_id)
        {
            return Ok(empty());
        }
        let mode_option = inner
            .config_options
            .borrow()
            .iter()
            .find(|option| option["category"] == "mode" && option["type"] == "select")
            .cloned();
        if mode_option.is_none() && mode_state.is_some() {
            let started = self.started()?;
            inner
                .session_write(
                    "session/set_mode",
                    json!({ "sessionId": started.session_id, "modeId": mode_id }),
                )
                .await?;
            update_current_mode(self, mode_id);
            return Ok(empty());
        }
        let config_id = mode_option
            .as_ref()
            .and_then(|option| option["id"].as_str())
            .unwrap_or("mode")
            .to_owned();
        self.set_config_option(
            &config_id,
            ConfigValue::Text(mode_id.to_owned()),
            WriteOptions::default(),
        )
        .await?;
        // The options kept, not the answer: an update the agent pushed meanwhile won over it.
        let live = inner.config_options.borrow().clone();
        let reported = model::parse_session_mode_state(&json!({ "configOptions": live }));
        match reported {
            Some(reported) => update_current_mode(self, &reported.current_mode_id),
            None => update_current_mode(self, mode_id),
        }
        Ok(empty())
    }

    /// `setSessionModel`: v1's `session/set_model`.
    pub async fn set_session_model(
        &self,
        model_id: &str,
        meta: Option<Value>,
    ) -> Result<Value, AcpError> {
        let started = self.started()?;
        let mut payload = json!({ "sessionId": started.session_id, "modelId": model_id });
        if let Some(meta) = meta {
            payload["_meta"] = meta;
        }
        self.inner()
            .session_write("session/set_model", payload)
            .await
    }

    /// `setModel`: the live model option, falling back to setup or the legacy `model` id.
    pub async fn set_model(&self, model: &str) -> Result<(), AcpError> {
        self.set_model_with_options(model, WriteOptions::default())
            .await
    }

    pub(crate) async fn set_model_with_options(
        &self,
        model: &str,
        options: WriteOptions,
    ) -> Result<(), AcpError> {
        self.write_config_option(None, ConfigValue::Text(model.to_owned()), options)
            .await
            .map(drop)
    }
}

fn update_current_mode(runtime: &AcpRuntime, mode_id: &str) {
    if let Some(modes) = runtime.inner().lock().mode_state.as_mut() {
        modes.current_mode_id = mode_id.to_owned();
    }
}

/// `configOptionCurrentValueMatches`.
fn current_value_matches(option: &Value, value: &ConfigValue) -> bool {
    let current = &option["currentValue"];
    if option["type"] == "boolean" {
        return matches!(value, ConfigValue::Bool(value) if current == value);
    }
    let Some(current) = current.as_str() else {
        return false;
    };
    let value = match value {
        ConfigValue::Text(text) => text.clone(),
        ConfigValue::Bool(value) => value.to_string(),
    };
    js_trim(current) == js_trim(&value)
}
