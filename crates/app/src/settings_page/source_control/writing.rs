use gpui_kit::component::input::Textarea;
use tern_protocol::source_control::{WriterModel, WritingMode};

use super::*;

impl SourceControlView {
    pub(super) fn sync_instructions(
        &mut self,
        settings: &ServerSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = &settings.source_control_writing_style.custom_instructions;
        if self.saved_instructions.as_ref() != Some(saved) {
            self.saved_instructions = Some(saved.clone());
            self.instructions
                .update(cx, |input, cx| input.set_value(saved.clone(), window, cx));
        }
    }

    pub(super) fn writing(
        &self,
        settings: &ServerSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = text(cx);
        let current = settings.source_control_writing_style.mode;
        let modes = [
            (WritingMode::RepositoryConventions, t.repository),
            (WritingMode::ConventionalCommits, t.conventional),
            (WritingMode::Custom, t.custom),
        ];
        let mode = dropdown(
            "git-writing-mode",
            modes
                .iter()
                .find(|(mode, _)| *mode == current)
                .map_or(t.repository, |(_, text)| *text)
                .to_owned(),
            modes
                .into_iter()
                .map(|(mode, text)| (mode, text.into(), current == mode))
                .collect(),
            self.saving,
            cx,
            |this, mode, window, cx| {
                this.save(
                    json!({"sourceControlWritingStyle": {"mode": mode}}),
                    None,
                    window,
                    cx,
                );
            },
        );
        let templates = Switch::new("git-writing-templates")
            .checked(
                settings
                    .source_control_writing_style
                    .follow_change_request_templates,
            )
            .disabled(self.saving)
            .on_click(cx.listener(|this, checked, window, cx| {
                this.save(
                    json!({"sourceControlWritingStyle": {"followChangeRequestTemplates": checked}}),
                    None,
                    window,
                    cx,
                );
            }));
        let model = self.model_picker(settings, cx);
        v_flex()
            .child(heading(t.writing))
            .child(super::super::row(t.style, Some(t.style_help), mode, cx))
            .children((current == WritingMode::Custom).then(|| {
                v_flex().gap_2().py_2()
                    .child(Textarea::new(&self.instructions).w_full().aria_label(t.instructions).disabled(self.saving))
                    .child(h_flex().justify_end().child(
                        button("git-writing-save-instructions", t.save).disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let instructions = this.instructions.read(cx).value();
                                this.save(json!({"sourceControlWritingStyle": {"customInstructions": instructions.trim()}}), None, window, cx);
                            })),
                    ))
            }))
            .child(super::super::row(t.templates, Some(t.templates_help), templates.into_any_element(), cx))
            .child(super::super::row(t.model, Some(t.model_help), model, cx))
    }

    fn model_picker(&self, settings: &ServerSettings, cx: &mut Context<Self>) -> AnyElement {
        let t = text(cx);
        let current = settings.source_control_writer_model_selection.as_ref();
        let choices = models(settings, cx);
        let label = |selection: &WriterModel| {
            choices
                .iter()
                .find(|(choice, _)| same_model(selection, choice))
                .map_or_else(|| selection.model.clone(), |(_, label)| label.clone())
        };
        let default = settings
            .text_generation_model_selection
            .as_ref()
            .map_or_else(
                || t.model_default.to_owned(),
                |selection| format!("{} ({})", t.model_default, label(selection)),
            );
        let selected = current.map_or_else(|| t.model_default.to_owned(), label);
        let mut options = vec![(None, default, current.is_none())];
        options.extend(choices.into_iter().map(|(choice, label)| {
            let checked = current.is_some_and(|selection| same_model(selection, &choice));
            (Some(choice), label, checked)
        }));
        let disabled = self.saving || (options.len() == 1 && current.is_none());
        dropdown(
            "git-writing-model",
            selected,
            options,
            disabled,
            cx,
            |this, mut model, window, cx| {
                // Picking the current model again keeps its configured options.
                if let (Some(next), Some(saved)) = (
                    &mut model,
                    super::settings(cx).and_then(|settings| {
                        settings.source_control_writer_model_selection.as_ref()
                    }),
                ) && same_model(next, saved)
                {
                    next.options.clone_from(&saved.options);
                }
                this.save(
                    json!({"sourceControlWriterModelSelection": model}),
                    None,
                    window,
                    cx,
                );
            },
        )
    }
}

fn same_model(first: &WriterModel, second: &WriterModel) -> bool {
    first.instance_id == second.instance_id && first.model == second.model
}

fn models(settings: &ServerSettings, cx: &App) -> Vec<(WriterModel, String)> {
    let selection = |instance_id: &str, model: &str| WriterModel {
        instance_id: instance_id.into(),
        model: model.into(),
        options: vec![],
    };
    let mut choices = Vec::new();
    if let Some(providers) = cx
        .try_global::<ProvidersShown>()
        .and_then(|shown| shown.0.as_ref())
        .and_then(|state| state.providers.as_ref())
    {
        for provider in providers.iter().filter(|provider| {
            provider.enabled
                && provider.supports_text_generation != Some(false)
                && provider.availability.as_deref() != Some("unavailable")
        }) {
            let name = provider
                .display_name
                .as_deref()
                .unwrap_or(&provider.instance_id);
            let hidden = settings
                .provider_model_preferences
                .as_ref()
                .and_then(|prefs| prefs.get(&provider.instance_id));
            for model in &provider.models {
                let configured = settings
                    .source_control_writer_model_selection
                    .as_ref()
                    .is_some_and(|saved| {
                        saved.instance_id == provider.instance_id && saved.model == model.slug
                    });
                if !configured
                    && hidden.is_some_and(|prefs| prefs.hidden_models.contains(&model.slug))
                {
                    continue;
                }
                choices.push((
                    selection(&provider.instance_id, &model.slug),
                    format!("{name} — {}", model.name),
                ));
            }
        }
    }
    choices
}
