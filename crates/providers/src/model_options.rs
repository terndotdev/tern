//! The options the user last chose for each model, such as its reasoning
//! effort and fast mode, so picking the model again brings them back.
//!
//! Ported from `stickyOptionsByModelByProvider` in
//! `upstream/apps/web/src/composerDraftStore.ts` and the pick in
//! `upstream/apps/web/src/components/chat/useComposerSelection.ts`.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::shell::ModelSelection;

use crate::model_picker;
use crate::models::{ModelChoice, OptionValue, set_options};

/// The options last chosen, by provider instance and then by model slug.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RememberedOptions(BTreeMap<String, BTreeMap<String, Vec<(String, OptionValue)>>>);

impl RememberedOptions {
    /// The options kept in `value`, as [`Self::write`] wrote them. A part
    /// that is not in that form, such as one a later version wrote, is left
    /// out.
    pub fn read(value: Option<&Value>) -> Self {
        let Some(instances) = value.and_then(Value::as_object) else {
            return Self::default();
        };
        let remembered = instances
            .iter()
            .filter_map(|(instance, models)| {
                let models: BTreeMap<_, _> = models
                    .as_object()?
                    .iter()
                    .filter_map(|(model, options)| {
                        let options: Vec<_> = options
                            .as_array()?
                            .iter()
                            .filter_map(|option| {
                                Some((
                                    option.get("id")?.as_str()?.to_owned(),
                                    OptionValue::from_json(option.get("value")?)?,
                                ))
                            })
                            .collect();
                        (!options.is_empty()).then(|| (model.clone(), options))
                    })
                    .collect();
                (!models.is_empty()).then(|| (instance.clone(), models))
            })
            .collect();
        Self(remembered)
    }

    /// The options as JSON: an object of instance id to an object of model
    /// slug to a list of `{ id, value }`, the form selections carry.
    pub fn write(&self) -> Value {
        let instances: Map<String, Value> = self
            .0
            .iter()
            .map(|(instance, models)| {
                let models: Map<String, Value> = models
                    .iter()
                    .map(|(model, options)| (model.clone(), encode(options)))
                    .collect();
                (instance.clone(), Value::Object(models))
            })
            .collect();
        Value::Object(instances)
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Remembers the options `selection` sets for its model, in place of
    /// what was remembered for it. A selection without options forgets the
    /// model's. Returns whether anything changed.
    pub fn remember(&mut self, selection: &ModelSelection) -> bool {
        let field = |name: &str| selection.0.get(name).and_then(Value::as_str);
        let (Some(instance), Some(model)) = (field("instanceId"), field("model")) else {
            return false;
        };
        let options: Vec<_> = set_options(selection)
            .into_iter()
            .filter_map(|(id, value)| Some((id, OptionValue::from_json(&value)?)))
            .collect();
        if options.is_empty() {
            let Some(models) = self.0.get_mut(instance) else {
                return false;
            };
            let removed = models.remove(model).is_some();
            if models.is_empty() {
                self.0.remove(instance);
            }
            return removed;
        }
        let models = self.0.entry(instance.to_owned()).or_default();
        if models.get(model) == Some(&options) {
            return false;
        }
        models.insert(model.to_owned(), options);
        true
    }

    /// The selections that bring `saved`, what a server keeps, up to date
    /// with these options: one for each model whose options differ. A model
    /// only the server has options for is left to it, since another client
    /// may have chosen them.
    pub fn missing_from(&self, saved: &Self) -> Vec<ModelSelection> {
        let mut missing = Vec::new();
        for (instance, models) in &self.0 {
            for (model, options) in models {
                let held = saved.0.get(instance).and_then(|models| models.get(model));
                if held != Some(options) {
                    missing.push(ModelSelection(json!({
                        "instanceId": instance, "model": model, "options": encode(options),
                    })));
                }
            }
        }
        missing
    }

    /// The selection that picks `choice`: with the options last chosen for
    /// it that it still offers, else, when `current` is on the same model,
    /// with the options `current` sets, else with none, so the provider's
    /// defaults apply.
    pub fn selection(
        &self,
        choice: &ModelChoice,
        current: Option<&ModelSelection>,
    ) -> ModelSelection {
        let remembered = self
            .0
            .get(&choice.instance_id)
            .and_then(|models| models.get(&choice.slug));
        let options: Vec<Value> = match remembered {
            Some(options) => options
                .iter()
                .filter(|(id, value)| offers(choice, id, value))
                .map(|(id, value)| json!({ "id": id, "value": value.to_json() }))
                .collect(),
            None => current
                .filter(|current| choice.is(current))
                .map(|current| {
                    set_options(current)
                        .into_iter()
                        .map(|(id, value)| json!({ "id": id, "value": value }))
                        .collect()
                })
                .unwrap_or_default(),
        };
        let mut selection = choice.selection();
        if !options.is_empty() {
            selection.0["options"] = Value::Array(options);
        }
        selection
    }

    /// `selection` with the options last chosen for its model, when
    /// `models` offers it, as [`Self::selection`] picks them. A model that
    /// is not offered keeps `selection` as it is.
    ///
    /// For a selection the user did not just pick, such as the one a new
    /// thread takes from the latest thread, which may have been started
    /// without the options the user chose for its model.
    pub fn restore(&self, selection: ModelSelection, models: &[ModelChoice]) -> ModelSelection {
        match models.iter().find(|choice| choice.is(&selection)) {
            Some(choice) => self.selection(choice, Some(&selection)),
            None => selection,
        }
    }
}

/// `options` as a list of `{ id, value }`.
fn encode(options: &[(String, OptionValue)]) -> Value {
    options
        .iter()
        .map(|(id, value)| json!({ "id": id, "value": value.to_json() }))
        .collect()
}

/// Whether `choice` offers option `id` with `value`: a choice the picker
/// lists for a select, or a flag for an on or off option.
fn offers(choice: &ModelChoice, id: &str, value: &OptionValue) -> bool {
    choice
        .options
        .iter()
        .find(|option| option.id == id)
        .is_some_and(|option| takes(option, value))
}

fn takes(option: &OptionDescriptor, value: &OptionValue) -> bool {
    match (&option.kind, value) {
        (OptionKind::Select { .. }, OptionValue::Choice(choice)) => {
            model_picker::offered_choices(option)
                .iter()
                .any(|offered| &offered.id == choice)
        }
        (OptionKind::Boolean, OptionValue::Flag(_)) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{option_value, with_option};

    fn descriptor(value: Value) -> OptionDescriptor {
        serde_json::from_value(value).unwrap()
    }

    fn effort(levels: &[&str]) -> OptionDescriptor {
        let options: Vec<Value> = levels
            .iter()
            .map(|level| json!({ "id": level, "label": level }))
            .collect();
        descriptor(json!({
            "id": "reasoningEffort", "label": "Reasoning", "type": "select",
            "role": "reasoning", "options": options,
        }))
    }

    fn fast() -> OptionDescriptor {
        descriptor(json!({ "id": "serviceTier", "label": "Fast Mode", "type": "boolean" }))
    }

    fn choice(instance: &str, slug: &str, options: Vec<OptionDescriptor>) -> ModelChoice {
        ModelChoice {
            instance_id: instance.into(),
            provider: instance.into(),
            driver: None,
            slug: slug.into(),
            name: slug.into(),
            short_name: slug.into(),
            is_legacy: false,
            runtime_modes: None,
            plan_mode: false,
            options,
        }
    }

    /// What the picker does: picks `choice` with what is remembered, then
    /// sets each option and remembers the result.
    fn pick(
        remembered: &mut RememberedOptions,
        choice: &ModelChoice,
        current: Option<&ModelSelection>,
        set: &[(&str, OptionValue)],
    ) -> ModelSelection {
        let mut selection = remembered.selection(choice, current);
        for (id, value) in set {
            selection = with_option(&selection, id, value.clone());
            remembered.remember(&selection);
        }
        selection
    }

    #[test]
    fn effort_and_fast_mode_come_back_with_their_model() {
        let opus = choice("claude", "opus", vec![effort(&["low", "high"]), fast()]);
        let sonnet = choice("claude", "sonnet", vec![effort(&["low", "high"]), fast()]);
        let mut remembered = RememberedOptions::default();
        let on_opus = pick(
            &mut remembered,
            &opus,
            None,
            &[
                ("reasoningEffort", OptionValue::Choice("high".into())),
                ("serviceTier", OptionValue::Flag(true)),
            ],
        );
        // Another model starts from its own defaults.
        let on_sonnet = pick(&mut remembered, &sonnet, Some(&on_opus), &[]);
        assert_eq!(on_sonnet.0.get("options"), None);
        // Back on the first model, from the favorites or the list, both
        // options return.
        let back = pick(&mut remembered, &opus, Some(&on_sonnet), &[]);
        assert_eq!(
            option_value(&back, &opus.options[0]),
            OptionValue::Choice("high".into())
        );
        assert_eq!(
            option_value(&back, &opus.options[1]),
            OptionValue::Flag(true)
        );
        // And they outlive a relaunch.
        let reread = RememberedOptions::read(Some(&remembered.write()));
        assert_eq!(reread, remembered);
        assert_eq!(reread.selection(&opus, None), back);
    }

    #[test]
    fn what_the_model_no_longer_offers_is_left_out() {
        let mut remembered = RememberedOptions::default();
        remembered.remember(&ModelSelection(json!({
            "instanceId": "codex", "model": "gpt",
            "options": [
                { "id": "reasoningEffort", "value": "xhigh" },
                { "id": "serviceTier", "value": true },
                { "id": "thinking", "value": true },
            ],
        })));
        // The model now offers no xhigh and no thinking switch, and takes
        // fast mode as a flag only.
        let gpt = choice("codex", "gpt", vec![effort(&["low", "high"]), fast()]);
        assert_eq!(
            remembered.selection(&gpt, None).0["options"],
            json!([{ "id": "serviceTier", "value": true }])
        );
        // A choice only a prompt sets is not restored either.
        let mut ultra = effort(&["low", "xhigh"]);
        if let OptionKind::Select {
            prompt_injected_values,
            ..
        } = &mut ultra.kind
        {
            prompt_injected_values.push("xhigh".into());
        }
        let gpt = choice("codex", "gpt", vec![ultra]);
        assert_eq!(remembered.selection(&gpt, None).0.get("options"), None);
    }

    #[test]
    fn without_a_memory_the_current_models_options_stay() {
        let opus = choice("claude", "opus", vec![effort(&["low", "high"])]);
        let current = ModelSelection(json!({
            "instanceId": "claude", "model": "opus", "options": { "reasoningEffort": "low" },
        }));
        let remembered = RememberedOptions::default();
        assert_eq!(
            option_value(
                &remembered.selection(&opus, Some(&current)),
                &opus.options[0]
            ),
            OptionValue::Choice("low".into())
        );
        // Another model's options do not carry over.
        let sonnet = choice("claude", "sonnet", vec![effort(&["low", "high"])]);
        assert_eq!(
            remembered
                .selection(&sonnet, Some(&current))
                .0
                .get("options"),
            None
        );
    }

    #[test]
    fn a_new_thread_on_a_favorite_takes_its_remembered_options() {
        // Effort and fast mode set on the favorite in the picker.
        let opus = choice("claude", "opus", vec![effort(&["low", "high"]), fast()]);
        let mut remembered = RememberedOptions::default();
        pick(
            &mut remembered,
            &opus,
            None,
            &[
                ("reasoningEffort", OptionValue::Choice("low".into())),
                ("serviceTier", OptionValue::Flag(true)),
            ],
        );
        // A new thread follows the latest thread, here one started on the
        // same model without options, so it would show the defaults.
        let latest = ModelSelection(json!({ "instanceId": "claude", "model": "opus" }));
        let models = [opus.clone()];
        let restored = remembered.restore(latest.clone(), &models);
        assert_eq!(
            option_value(&restored, &opus.options[0]),
            OptionValue::Choice("low".into())
        );
        assert_eq!(
            option_value(&restored, &opus.options[1]),
            OptionValue::Flag(true)
        );
        // Also over the other options the latest thread was started with.
        let latest_high = with_option(
            &latest,
            "reasoningEffort",
            OptionValue::Choice("high".into()),
        );
        assert_eq!(remembered.restore(latest_high, &models), restored);
        // A model the user set nothing for keeps the thread's options.
        let sonnet = choice("claude", "sonnet", vec![effort(&["low", "high"])]);
        let on_sonnet = ModelSelection(json!({
            "instanceId": "claude", "model": "sonnet",
            "options": [{ "id": "reasoningEffort", "value": "high" }],
        }));
        assert_eq!(
            remembered.restore(on_sonnet.clone(), &[opus.clone(), sonnet]),
            on_sonnet
        );
        // A model no provider offers now stays as it is.
        assert_eq!(remembered.restore(latest.clone(), &[]), latest);
    }

    #[test]
    fn a_restored_option_the_model_no_longer_offers_is_left_out() {
        let mut remembered = RememberedOptions::default();
        remembered.remember(&ModelSelection(json!({
            "instanceId": "claude", "model": "opus",
            "options": [
                { "id": "reasoningEffort", "value": "max" },
                { "id": "serviceTier", "value": true },
            ],
        })));
        let opus = choice("claude", "opus", vec![effort(&["low", "high"]), fast()]);
        let latest = ModelSelection(json!({ "instanceId": "claude", "model": "opus" }));
        assert_eq!(
            remembered.restore(latest, &[opus]).0["options"],
            json!([{ "id": "serviceTier", "value": true }])
        );
    }

    #[test]
    fn a_server_is_sent_only_the_models_whose_options_differ() {
        let on = |model: &str, effort: &str| {
            ModelSelection(json!({
                "instanceId": "claude", "model": model,
                "options": [{ "id": "effort", "value": effort }],
            }))
        };
        let mut here = RememberedOptions::default();
        for selection in [on("haiku", "low"), on("opus", "high"), on("sonnet", "low")] {
            here.remember(&selection);
        }
        let mut server = RememberedOptions::default();
        for selection in [on("opus", "low"), on("sonnet", "low"), on("fable", "max")] {
            server.remember(&selection);
        }
        assert_eq!(
            here.missing_from(&server),
            [on("haiku", "low"), on("opus", "high")]
        );
        assert_eq!(here.missing_from(&here), []);
    }

    #[test]
    fn a_selection_without_options_forgets_its_model() {
        let mut remembered = RememberedOptions::default();
        let set = ModelSelection(json!({
            "instanceId": "claude", "model": "opus",
            "options": [{ "id": "serviceTier", "value": true }],
        }));
        assert!(remembered.remember(&set));
        assert!(!remembered.remember(&set));
        assert!(remembered.remember(&ModelSelection(
            json!({ "instanceId": "claude", "model": "opus" })
        )));
        assert!(remembered.is_empty());
        assert_eq!(RememberedOptions::read(Some(&json!("junk"))), remembered);
    }
}
