//! Defaults for new threads on a server or in one of its projects.

mod page;
mod text;

use std::collections::BTreeMap;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections::servers::{ServerKey, ServerProject};
use tern_protocol::project::{PROJECTS_MUTATE, ProjectMutation};
use tern_protocol::server::{
    NewThreadDefaults, NewThreadDefaultsPatch, OptionDescriptor, OptionKind, ServerSettings,
    SettingsPatch, ThreadEnvMode, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::{ModelSelection, ProjectShell};
use tern_providers::model_picker;
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_providers_interface::modes;
use tern_providers_view::host::ProvidersShown;
use tern_ui::look::{self, Lucide};

use crate::workspace::{self, ServerSettingsShown};

pub(crate) use text::text;

#[derive(Clone, Copy)]
enum ModelRow {
    Default,
    Fallback,
}

impl ModelRow {
    fn saved(self, defaults: &NewThreadDefaults) -> &Option<Option<ModelSelection>> {
        match self {
            Self::Default => &defaults.default_model_selection,
            Self::Fallback => &defaults.fallback_model_selection,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Default => "new-thread-model",
            Self::Fallback => "new-thread-fallback",
        }
    }

    fn project_selection(self, project: &ProjectShell) -> Option<&ModelSelection> {
        match self {
            Self::Default => project.default_model_selection.as_ref(),
            Self::Fallback => project.fallback_model_selection.as_ref(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Server(ServerKey),
    Project(ServerProject),
}

#[derive(Clone)]
enum Change {
    Model(ModelRow, Option<ModelSelection>),
    Workspace(Option<ThreadEnvMode>),
    Permissions(Option<String>),
    /// Server only: whether agent-launched threads take the default model over their own.
    EnforceForAgents(bool),
}

impl Change {
    fn patch(&self) -> NewThreadDefaultsPatch {
        let mut patch = NewThreadDefaultsPatch::default();
        match self {
            Self::Model(ModelRow::Default, selection) => {
                patch.default_model_selection = Some(selection.clone());
            }
            Self::Model(ModelRow::Fallback, selection) => {
                patch.fallback_model_selection = Some(selection.clone());
            }
            Self::Workspace(mode) => patch.default_thread_env_mode = Some(*mode),
            Self::Permissions(mode) => patch.default_runtime_mode = Some(mode.clone()),
            Self::EnforceForAgents(enforce) => {
                patch.enforce_new_thread_defaults_for_agents = Some(*enforce);
            }
        }
        patch
    }

    fn confirmed(&self, settings: &ServerSettings) -> bool {
        let defaults = &settings.new_thread_defaults;
        match self {
            Self::Model(row, wanted) => row
                .saved(defaults)
                .as_ref()
                .is_some_and(|actual| same_selection(actual.as_ref(), wanted.as_ref())),
            Self::Workspace(mode) => &defaults.default_thread_env_mode == mode,
            Self::Permissions(mode) => &defaults.default_runtime_mode == mode,
            Self::EnforceForAgents(enforce) => {
                defaults.enforce_new_thread_defaults_for_agents == Some(*enforce)
            }
        }
    }

    fn confirmed_project(&self, project: &ProjectShell) -> bool {
        match self {
            Self::Model(row, wanted) => {
                same_selection(row.project_selection(project), wanted.as_ref())
            }
            Self::Workspace(mode) => &project.default_thread_env_mode == mode,
            Self::Permissions(mode) => &project.default_runtime_mode == mode,
            // Projects have no override of it, so a project never confirms it.
            Self::EnforceForAgents(_) => false,
        }
    }
}

fn same_selection(a: Option<&ModelSelection>, b: Option<&ModelSelection>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.0.get("instanceId") == b.0.get("instanceId")
                && a.0.get("model") == b.0.get("model")
                && models::set_options(a)
                    .into_iter()
                    .collect::<BTreeMap<_, _>>()
                    == models::set_options(b).into_iter().collect()
        }
        _ => false,
    }
}

pub(super) struct NewThreadsView {
    server: Option<ServerKey>,
    project: Option<ServerProject>,
    request: u64,
    saving: bool,
    error: bool,
    _settings: Subscription,
    _providers: Subscription,
}

impl NewThreadsView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            server: None,
            project: None,
            request: 0,
            saving: false,
            error: false,
            _settings: cx.observe_global::<ServerSettingsShown>(|this, cx| this.sync_server(cx)),
            _providers: cx.observe_global::<ProvidersShown>(|_, cx| cx.notify()),
        }
    }

    pub(super) fn project_open(&self) -> bool {
        self.project.is_some()
    }

    pub(super) fn set_project(&mut self, project: Option<ServerProject>, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            self.reset_request();
            cx.notify();
        }
    }

    fn reset_request(&mut self) {
        self.request += 1;
        self.saving = false;
        self.error = false;
    }

    fn sync_server(&mut self, cx: &mut Context<Self>) {
        let active = workspace::new_thread_settings(cx).map(|(server, _, _)| server);
        if self.server != active {
            self.server = active;
            self.reset_request();
        }
        cx.notify();
    }

    fn save(&mut self, target: Target, change: Change, cx: &mut Context<Self>) {
        let Some((server, config, _)) = workspace::new_thread_settings(cx) else {
            return;
        };
        let matches = match &target {
            Target::Server(key) => {
                key == &server && self.project.is_none() && config.supports_new_thread_defaults()
            }
            Target::Project(project) => {
                self.project.as_ref() == Some(project)
                    && config.supports_project_thread_defaults()
                    && workspace::project_thread_settings(project, cx).is_some()
            }
        };
        let Some((active, backend)) = workspace::source_control_backend(cx) else {
            return;
        };
        if !matches || active != server || self.server.as_ref() != Some(&server) || self.saving {
            return;
        }
        self.saving = true;
        self.error = false;
        self.request += 1;
        let request = self.request;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = match target {
                Target::Server(_) => {
                    let patch = SettingsPatch {
                        new_thread_defaults: change.patch(),
                        ..SettingsPatch::default()
                    };
                    backend
                        .call::<_, ServerSettings>(
                            UPDATE_SETTINGS,
                            UpdateSettingsInput::patch(patch),
                        )
                        .await
                        .is_ok_and(|result| {
                            result.is_ok_and(|settings| change.confirmed(&settings))
                        })
                }
                Target::Project(project) => {
                    let mutation = ProjectMutation::UpdateThreadDefaults {
                        command_id: tern_core::command::new_id(),
                        project_id: project.id.clone(),
                        defaults: change.patch(),
                    };
                    backend
                        .call::<_, ProjectShell>(PROJECTS_MUTATE, mutation)
                        .await
                        .is_ok_and(|result| {
                            result.is_ok_and(|reply| {
                                reply.id == project.id && change.confirmed_project(&reply)
                            })
                        })
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.request == request {
                    this.saving = false;
                    this.error = !saved;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn menu(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        items: Vec<(String, bool, Change)>,
        target: &Target,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.weak_entity();
        let target = target.clone();
        Button::new(id)
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(self.saving || items.is_empty())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                items.iter().fold(
                    menu.max_h(px(340.)).scrollable(true),
                    |menu, (label, selected, change)| {
                        let (entity, target, change) =
                            (entity.clone(), target.clone(), change.clone());
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(*selected)
                                .on_click(move |_, _, cx| {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.save(target.clone(), change.clone(), cx)
                                    });
                                }),
                        )
                    },
                )
            })
            .into_any_element()
    }

    fn model_row(
        &self,
        row: ModelRow,
        defaults: &NewThreadDefaults,
        models: &[ModelChoice],
        target: &Target,
        project: Option<&ProjectShell>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let (label, help) = match row {
            ModelRow::Default => (t.model, t.model_help),
            ModelRow::Fallback => (t.fallback, t.fallback_help),
        };
        let global = row.saved(defaults);
        let project_selection = project.and_then(|project| row.project_selection(project));
        if project.is_none() && global.is_none() {
            return super::row(label, Some(help), muted(t.missing, cx), cx);
        }
        let saved = project_selection.or_else(|| global.as_ref().and_then(Option::as_ref));
        let current = saved
            .as_ref()
            .and_then(|saved| models.iter().find(|choice| choice.is(saved)));
        let selected = match (current, saved) {
            (Some(model), _) => model.name.as_str(),
            (None, Some(saved)) => saved.0["model"].as_str().unwrap_or(t.unavailable_model),
            _ => t.automatic,
        };
        let items = models
            .iter()
            .map(|model| {
                let same = saved.is_some_and(|saved| model.is(saved));
                let selection = if same {
                    saved.cloned()
                } else {
                    Some(model.selection())
                };
                (
                    format!("{} / {}", model.provider, model.name),
                    same && (project.is_none() || project_selection.is_some()),
                    Change::Model(row, selection),
                )
            })
            .collect();
        let reset_id = match row {
            ModelRow::Default => "new-thread-model-reset",
            ModelRow::Fallback => "new-thread-fallback-reset",
        };
        let reset = if project.is_some() {
            project_selection
        } else {
            saved
        };
        let reset = reset.map(|_| {
            let target = target.clone();
            let hint = if project.is_some() {
                t.inherit
            } else {
                t.reset
            };
            look::icon_button(reset_id, Lucide::RotateCcw, hint)
                .disabled(self.saving)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.save(target.clone(), Change::Model(row, None), cx)
                }))
        });
        let selected = SharedString::from(selected.to_owned());
        let options = current
            .zip(saved)
            .map(|(choice, saved)| {
                let layout = model_picker::layout(&choice.options);
                [layout.reasoning, layout.speed]
                    .into_iter()
                    .flatten()
                    .filter_map(|option| self.model_option(row, saved, option, target, cx))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let control = v_flex()
            .items_end()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(self.menu(row.id(), selected, items, target, cx))
                    .children(reset),
            )
            .children(
                (current.is_none() && saved.is_some()).then(|| muted(t.unavailable_model, cx)),
            )
            .children((!options.is_empty()).then(|| h_flex().gap_2().children(options)));
        let help = if project.is_some() && matches!(row, ModelRow::Default) {
            t.project_model_help
        } else {
            help
        };
        let control = with_source(
            control.into_any_element(),
            project,
            project_selection.is_some(),
            cx,
        );
        super::row(label, Some(help), control, cx)
    }

    fn model_option(
        &self,
        row: ModelRow,
        saved: &ModelSelection,
        option: &OptionDescriptor,
        target: &Target,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let t = text(cx);
        let current = models::option_value(saved, option);
        let name = |value: &OptionValue| match value {
            OptionValue::Choice(id) => {
                let label = model_picker::offered_choices(option)
                    .into_iter()
                    .find(|choice| &choice.id == id)
                    .map_or(id.as_str(), |choice| choice.label.as_str());
                crate::l10n::choice_name(cx, &option.id, id, label)
            }
            OptionValue::Flag(true) => t.fast.to_owned(),
            OptionValue::Flag(false) => t.standard.to_owned(),
        };
        let choices = match option.kind {
            OptionKind::Select { .. } => model_picker::offered_choices(option)
                .into_iter()
                .map(|choice| OptionValue::Choice(choice.id.clone()))
                .collect::<Vec<_>>(),
            OptionKind::Boolean => vec![OptionValue::Flag(false), OptionValue::Flag(true)],
            OptionKind::Unknown => return None,
        };
        let items = choices
            .into_iter()
            .map(|choice| {
                let label = name(&choice);
                let checked = choice == current;
                let next = models::with_option(saved, &option.id, choice);
                (label, checked, Change::Model(row, Some(next)))
            })
            .collect();
        let id = match (row, model_picker::is_reasoning(option)) {
            (ModelRow::Default, true) => "new-thread-model-effort",
            (ModelRow::Default, false) => "new-thread-model-speed",
            (ModelRow::Fallback, true) => "new-thread-fallback-effort",
            (ModelRow::Fallback, false) => "new-thread-fallback-speed",
        };
        Some(self.menu(id, name(&current), items, target, cx))
    }
}

fn with_source(
    control: AnyElement,
    project: Option<&ProjectShell>,
    overridden: bool,
    cx: &App,
) -> AnyElement {
    if project.is_none() {
        return control;
    }
    let t = text(cx);
    v_flex()
        .items_end()
        .gap_1()
        .child(control)
        .child(muted(
            if overridden {
                t.project_source
            } else {
                t.global_source
            },
            cx,
        ))
        .into_any_element()
}

fn muted(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
        .into_any_element()
}
