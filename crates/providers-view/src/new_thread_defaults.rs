//! Defaults for new threads on a server or in one of its projects: the
//! settings page's New threads section. The settings page shows it and puts
//! its functions in a [`Host`].

mod page;
mod text;

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backend::Backend;
use tern_protocol::ids::ProjectId;
use tern_protocol::project::{PROJECTS_MUTATE, ProjectMutation};
use tern_protocol::server::{
    NewThreadDefaults, NewThreadDefaultsPatch, OptionDescriptor, OptionKind, ServerConfig,
    ServerSettings, SettingsPatch, ThreadEnvMode, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::{ModelSelection, ProjectShell};
use tern_providers::model_picker;
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_providers_interface::modes;
use tern_ui::look::{self, Lucide};

use crate::content::{Content, on_providers};
use crate::text::choice_name;

pub use text::{Text, text};

/// The connected server, as the section reads it.
pub struct ActiveServer<'a> {
    /// The server's origin, which tells servers apart.
    pub origin: &'a str,
    /// What the sidebar calls the server, shown when it names no machine.
    pub label: &'a str,
    /// Its settings, environment and providers.
    pub config: &'a ServerConfig,
    /// The models the composer offers on it.
    pub models: &'a [ModelChoice],
}

/// A project on one server, whose defaults the section shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The origin of the server the project is on.
    pub server: String,
    pub id: ProjectId,
}

/// What the section reads from the app: the connected server, its projects
/// and the backend that saves to it.
pub trait Host {
    /// The connected server, while there is one.
    fn server<'a>(&self, cx: &'a App) -> Option<ActiveServer<'a>>;
    /// `project` as the server lists it, while its server is the active one.
    fn project<'a>(&self, project: &Project, cx: &'a App) -> Option<&'a ProjectShell>;
    /// The connected server's origin and its backend, which saves a change.
    fn backend(&self, cx: &App) -> Option<(String, Backend)>;
    /// Calls [`NewThreadsView::sync_server`] whenever the server's settings
    /// change.
    fn observe(&self, cx: &mut Context<NewThreadsView>) -> Vec<Subscription>;
}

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
    /// The server, by its origin.
    Server(String),
    Project(Project),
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

/// The New threads section, which the settings page shows: the server's
/// defaults, or a project's when one is open.
pub struct NewThreadsView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    /// The origin of the server the section shows.
    server: Option<String>,
    project: Option<Project>,
    request: u64,
    saving: bool,
    error: bool,
    _settings: Vec<Subscription>,
    _providers: Subscription,
}

impl NewThreadsView {
    pub fn new(app: Rc<dyn Host>, content: &Entity<Content>, cx: &mut Context<Self>) -> Self {
        let settings = app.observe(cx);
        Self {
            app,
            server: None,
            project: None,
            request: 0,
            saving: false,
            error: false,
            _settings: settings,
            _providers: on_providers(content, cx, |_, cx| cx.notify()),
        }
    }

    pub fn project_open(&self) -> bool {
        self.project.is_some()
    }

    pub fn set_project(&mut self, project: Option<Project>, cx: &mut Context<Self>) {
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

    /// Follows the connected server: a change on its way to the server it
    /// replaced is forgotten, and the section draws again.
    pub fn sync_server(&mut self, cx: &mut Context<Self>) {
        let active = self.app.server(cx).map(|server| server.origin.to_owned());
        if self.server != active {
            self.server = active;
            self.reset_request();
        }
        cx.notify();
    }

    fn save(&mut self, target: Target, change: Change, cx: &mut Context<Self>) {
        let Some(server) = self.app.server(cx) else {
            return;
        };
        let matches = match &target {
            Target::Server(origin) => {
                origin == server.origin
                    && self.project.is_none()
                    && server.config.supports_new_thread_defaults()
            }
            Target::Project(project) => {
                self.project.as_ref() == Some(project)
                    && server.config.supports_project_thread_defaults()
                    && self.app.project(project, cx).is_some()
            }
        };
        let Some((active, backend)) = self.app.backend(cx) else {
            return;
        };
        if !matches
            || active != server.origin
            || self.server.as_deref() != Some(server.origin)
            || self.saving
        {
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
            return setting_row(label, Some(help), muted(t.missing, cx), cx);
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
        setting_row(label, Some(help), control, cx)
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
                choice_name(cx, &option.id, id, label)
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

/// One setting: its label and what it does, with its control on the right,
/// as the settings page draws its own.
fn setting_row(
    label: &'static str,
    help: Option<&str>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    look::setting_row(
        label,
        help.map(|help| look::with_code(help, cx)),
        control,
        cx,
    )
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
