//! The reasoning effort a thread's model runs at, as other views show it
//! beside the model's name.

use tern_l10n::Locale;
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::shell::ModelSelection;
use tern_providers::{model_picker, models};

use crate::text::choice_name_in;

/// The chosen effort, using the same choice labels as the composer. A
/// selection can outlive its model's catalog or include a newer value.
pub fn chosen(
    selection: &ModelSelection,
    options: &[OptionDescriptor],
    locale: Locale,
) -> Option<String> {
    let reasoning = model_picker::layout(options).reasoning;
    models::set_options(selection)
        .into_iter()
        .find_map(|(id, value)| {
            let value = value.as_str()?;
            if let Some(option) = reasoning.filter(|option| option.id == id)
                && let OptionKind::Select { options, .. } = &option.kind
            {
                return Some(
                    options
                        .iter()
                        .find(|choice| choice.id == value)
                        .map_or_else(
                            || value.to_owned(),
                            |choice| choice_name_in(locale, &id, value, &choice.label),
                        ),
                );
            }
            model_picker::is_reasoning_id(&id).then(|| value.to_owned())
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_l10n::Locale::{English, Korean};

    use super::*;

    #[test]
    fn the_effort_uses_composer_labels_and_keeps_unlisted_values() {
        let catalog = serde_json::from_value::<Vec<_>>(json!([{
            "id": "effort", "label": "Reasoning effort", "type": "select",
            "current_value": "high", "options": [{"id": "high", "label": "High"}],
        }]))
        .unwrap();
        let explicit = ModelSelection(json!({"options": [{"id": "effort", "value": "high"}]}));
        assert_eq!(
            chosen(&explicit, &catalog, English).as_deref(),
            Some("High")
        );
        assert_eq!(chosen(&explicit, &catalog, Korean).as_deref(), Some("높음"));

        let absent = ModelSelection(json!({"options": {"fastMode": true}}));
        assert_eq!(chosen(&absent, &catalog, English), None);
        assert_eq!(chosen(&absent, &catalog, Korean), None);

        let unlisted = ModelSelection(json!({"options": {"effort": "future-level"}}));
        for locale in [English, Korean] {
            assert_eq!(
                chosen(&unlisted, &catalog, locale).as_deref(),
                Some("future-level")
            );
            assert_eq!(
                chosen(&unlisted, &[], locale).as_deref(),
                Some("future-level")
            );
        }
    }
}
