//! Session config options, modes and models, ported from upstream's `runtimeModel.ts`: the
//! lookups in a session's config options and the mode state a session setup response describes.
//! Config options are the compat `SessionConfigOption` objects as sent (`id`, `type`, `category`,
//! `currentValue`, `options`).

use serde_json::Value;

use super::js::{js_trim, str_field};

/// A mode a session can be in (`AcpSessionMode`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpSessionMode {
    /// Its id, trimmed.
    pub id: String,
    /// Its name, trimmed.
    pub name: String,
    /// Its description, trimmed, when not blank.
    pub description: Option<String>,
}

/// The modes of a session and the one it is in (`AcpSessionModeState`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpSessionModeState {
    /// The mode it is in, trimmed.
    pub current_mode_id: String,
    /// The modes it can be in.
    pub available_modes: Vec<AcpSessionMode>,
}

/// The `configOptions` of a session setup response or update, when it is an array.
pub fn config_options_of(response: &Value) -> Option<&[Value]> {
    response
        .get("configOptions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
}

fn is_select(option: &Value) -> bool {
    str_field(Some(option), "type") == Some("select")
}

fn option_id(option: &Value) -> &str {
    js_trim(str_field(Some(option), "id").unwrap_or(""))
}

/// The model option (`findModelConfigOption`): the first select option of category `model` with
/// a nonblank id. ACP resolves options in the same category by array order.
pub fn find_model_config_option(config_options: Option<&[Value]>) -> Option<&Value> {
    config_options?.iter().find(|option| {
        str_field(Some(option), "category") == Some("model")
            && is_select(option)
            && !option_id(option).is_empty()
    })
}

/// The id of a session setup response's model option, trimmed (`extractModelConfigId`).
pub fn extract_model_config_id(session_response: &Value) -> Option<String> {
    find_model_config_option(config_options_of(session_response))
        .map(|option| option_id(option).to_owned())
}

/// The option whose trimmed id is `config_id` trimmed (`findSessionConfigOption`).
pub fn find_session_config_option<'a>(
    config_options: Option<&'a [Value]>,
    config_id: &str,
) -> Option<&'a Value> {
    let config_id = js_trim(config_id);
    if config_id.is_empty() {
        return None;
    }
    config_options?
        .iter()
        .find(|option| option_id(option) == config_id)
}

/// Every value a select option offers, groups flattened (`collectSessionConfigOptionValues`);
/// none for another type.
pub fn collect_session_config_option_values(config_option: &Value) -> Vec<String> {
    if !is_select(config_option) {
        return Vec::new();
    }
    select_entries(config_option, |entry| entry.get("value").is_none())
        .filter_map(|entry| entry.get("value"))
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// The entries of a select option with groups flattened into their options. Upstream tells a
/// group by a missing `value` when collecting values and by an `options` key when reading modes,
/// so `is_group` says which.
fn select_entries(
    config_option: &Value,
    is_group: fn(&Value) -> bool,
) -> impl Iterator<Item = &Value> {
    config_option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(move |entry| {
            if is_group(entry) {
                let options = entry.get("options").and_then(Value::as_array);
                options.map(Vec::as_slice).unwrap_or_default().iter()
            } else {
                std::slice::from_ref(entry).iter()
            }
        })
}

/// The mode state of a session setup response (`parseSessionModeState`): its `modes`, or else
/// its select option of category `mode`. `None` when there is no current mode or no mode with an
/// id and a name.
pub fn parse_session_mode_state(session_response: &Value) -> Option<AcpSessionModeState> {
    parse_session_mode_state_parts(
        session_response.get("modes"),
        config_options_of(session_response),
    )
}

/// [`parse_session_mode_state`] of a response's `modes` and `configOptions`.
pub(crate) fn parse_session_mode_state_parts(
    modes: Option<&Value>,
    config_options: Option<&[Value]>,
) -> Option<AcpSessionModeState> {
    // (id, name, description) of each mode as sent.
    type RawMode<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let (current_mode_id, raw_modes): (&str, Vec<RawMode<'_>>) = match modes {
        Some(modes) if !modes.is_null() => (
            str_field(Some(modes), "currentModeId").unwrap_or(""),
            modes
                .get("availableModes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|mode| {
                    (
                        str_field(Some(mode), "id"),
                        str_field(Some(mode), "name"),
                        str_field(Some(mode), "description"),
                    )
                })
                .collect(),
        ),
        _ => {
            let mode_config = config_options?.iter().find(|option| {
                str_field(Some(option), "category") == Some("mode") && is_select(option)
            })?;
            (
                str_field(Some(mode_config), "currentValue").unwrap_or(""),
                select_entries(mode_config, |entry| entry.get("options").is_some())
                    .map(|option| {
                        (
                            str_field(Some(option), "value"),
                            str_field(Some(option), "name"),
                            str_field(Some(option), "description"),
                        )
                    })
                    .collect(),
            )
        }
    };
    let current_mode_id = js_trim(current_mode_id);
    if current_mode_id.is_empty() {
        return None;
    }
    let available_modes: Vec<AcpSessionMode> = raw_modes
        .into_iter()
        .filter_map(|(id, name, description)| {
            let id = js_trim(id.unwrap_or(""));
            let name = js_trim(name.unwrap_or(""));
            if id.is_empty() || name.is_empty() {
                return None;
            }
            Some(AcpSessionMode {
                id: id.to_owned(),
                name: name.to_owned(),
                description: description
                    .map(js_trim)
                    .filter(|description| !description.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect();
    if available_modes.is_empty() {
        return None;
    }
    Some(AcpSessionModeState {
        current_mode_id: current_mode_id.to_owned(),
        available_modes,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_mode_state_from_session_setup_responses() {
        let state = parse_session_mode_state(&json!({
            "sessionId": "session-1",
            "modes": {
                "currentModeId": " code ",
                "availableModes": [
                    { "id": " ask ", "name": " Ask ", "description": " Request approval " },
                    { "id": " code ", "name": " Code " },
                ],
            },
            "configOptions": [],
        }));
        assert_eq!(
            state,
            Some(AcpSessionModeState {
                current_mode_id: "code".to_owned(),
                available_modes: vec![
                    AcpSessionMode {
                        id: "ask".to_owned(),
                        name: "Ask".to_owned(),
                        description: Some("Request approval".to_owned()),
                    },
                    AcpSessionMode {
                        id: "code".to_owned(),
                        name: "Code".to_owned(),
                        description: None,
                    },
                ],
            })
        );
    }

    #[test]
    fn reads_modes_from_a_grouped_mode_option() {
        let response = json!({
            "configOptions": [
                { "id": "model", "name": "Model", "type": "select", "category": "model", "currentValue": "a", "options": [{ "value": "a", "name": "A" }] },
                {
                    "id": "mode", "name": "Mode", "type": "select", "category": "mode", "currentValue": "plan",
                    "options": [
                        { "group": "g", "name": "Group", "options": [{ "value": "plan", "name": "Plan", "description": " Think " }] },
                        { "value": "act", "name": "Act" },
                    ],
                },
            ],
        });
        let state = parse_session_mode_state(&response).expect("modes");
        assert_eq!(state.current_mode_id, "plan");
        assert_eq!(state.available_modes.len(), 2);
        assert_eq!(
            state.available_modes[0].description.as_deref(),
            Some("Think")
        );
        let options = config_options_of(&response);
        assert_eq!(extract_model_config_id(&response).as_deref(), Some("model"));
        let mode = find_session_config_option(options, " mode ").expect("mode option");
        assert_eq!(collect_session_config_option_values(mode), ["plan", "act"]);
        assert_eq!(find_session_config_option(options, " "), None);
    }
}
