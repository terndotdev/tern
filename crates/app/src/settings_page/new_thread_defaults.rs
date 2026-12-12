//! Defaults for new threads on the settings page's active server.

mod text;

use std::collections::BTreeMap;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_protocol::server::{
    NewThreadDefaults, OptionDescriptor, OptionKind, ServerSettings, SettingsPatch, ThreadEnvMode,
    UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::ModelSelection;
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
}

#[derive(Clone)]
enum Change {
    Model(ModelRow, Option<ModelSelection>),
    Workspace(Option<ThreadEnvMode>),
    Permissions(Option<String>),
}

impl Change {
    fn patch(&self) -> SettingsPatch {
        let mut patch = SettingsPatch::default();
        match self {
            Self::Model(ModelRow::Default, selection) => {
                patch.default_model_selection = Some(selection.clone());
            }
            Self::Model(ModelRow::Fallback, selection) => {
                patch.fallback_model_selection = Some(selection.clone());
            }
            Self::Workspace(mode) => patch.default_thread_env_mode = Some(*mode),
            Self::Permissions(mode) => patch.default_runtime_mode = Some(mode.clone()),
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
            request: 0,
            saving: false,
            error: false,
            _settings: cx.observe_global::<ServerSettingsShown>(|this, cx| this.sync_server(cx)),
            _providers: cx.observe_global::<ProvidersShown>(|_, cx| cx.notify()),
        }
    }

    fn sync_server(&mut self, cx: &mut Context<Self>) {
        let active = workspace::new_thread_settings(cx).map(|(server, _, _)| server);
        if self.server != active {
            self.server = active;
            self.request += 1;
            self.saving = false;
            self.error = false;
        }
        cx.notify();
    }

    fn save(&mut self, server: &ServerKey, change: Change, cx: &mut Context<Self>) {
        if !workspace::new_thread_settings(cx)
            .is_some_and(|(key, config, _)| &key == server && config.supports_new_thread_defaults())
        {
            return;
        }
        let Some((active, backend)) = workspace::source_control_backend(cx) else {
            return;
        };
        if &active != server || self.server.as_ref() != Some(server) || self.saving {
            return;
        }
        self.saving = true;
        self.error = false;
        self.request += 1;
        let request = self.request;
        let answer = backend
            .call::<_, ServerSettings>(UPDATE_SETTINGS, UpdateSettingsInput::patch(change.patch()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = answer
                .await
                .is_ok_and(|result| result.is_ok_and(|settings| change.confirmed(&settings)));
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
        server: &ServerKey,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.weak_entity();
        let server = server.clone();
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
                        let (entity, server, change) =
                            (entity.clone(), server.clone(), change.clone());
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(*selected)
                                .on_click(move |_, _, cx| {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.save(&server, change.clone(), cx)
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
        saved: &Option<Option<ModelSelection>>,
        models: &[ModelChoice],
        server: &ServerKey,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let (label, help) = match row {
            ModelRow::Default => (t.model, t.model_help),
            ModelRow::Fallback => (t.fallback, t.fallback_help),
        };
        let Some(saved) = saved else {
            return super::row(label, Some(help), muted(t.missing, cx), cx);
        };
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
                let selected = saved.as_ref().is_some_and(|saved| model.is(saved));
                let selection = if selected {
                    saved.clone()
                } else {
                    Some(model.selection())
                };
                (
                    format!("{} / {}", model.provider, model.name),
                    selected,
                    Change::Model(row, selection),
                )
            })
            .collect();
        let reset_id = match row {
            ModelRow::Default => "new-thread-model-reset",
            ModelRow::Fallback => "new-thread-fallback-reset",
        };
        let target = server.clone();
        let reset = saved.is_some().then(|| {
            look::icon_button(reset_id, Lucide::RotateCcw, t.reset)
                .disabled(self.saving)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.save(&target, Change::Model(row, None), cx)
                }))
        });
        let selected = SharedString::from(selected.to_owned());
        let options = current
            .zip(saved.as_ref())
            .map(|(choice, saved)| {
                let layout = model_picker::layout(&choice.options);
                [layout.reasoning, layout.speed]
                    .into_iter()
                    .flatten()
                    .filter_map(|option| self.model_option(row, saved, option, server, cx))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let control = v_flex()
            .items_end()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(self.menu(row.id(), selected, items, server, cx))
                    .children(reset),
            )
            .children(
                (current.is_none() && saved.is_some()).then(|| muted(t.unavailable_model, cx)),
            )
            .children((!options.is_empty()).then(|| h_flex().gap_2().children(options)));
        super::row(label, Some(help), control.into_any_element(), cx)
    }

    fn model_option(
        &self,
        row: ModelRow,
        saved: &ModelSelection,
        option: &OptionDescriptor,
        server: &ServerKey,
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
        Some(self.menu(id, name(&current), items, server, cx))
    }
}

impl Render for NewThreadsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let Some((server, _, _)) = workspace::new_thread_settings(cx) else {
            return v_flex().pt_2().child(muted(t.connect, cx));
        };
        if self.server.as_ref() != Some(&server) {
            self.sync_server(cx);
        }
        let Some((_, config, models)) = workspace::new_thread_settings(cx) else {
            return v_flex().pt_2().child(muted(t.connect, cx));
        };
        let defaults = &config.settings.new_thread_defaults;
        let supported = config.supports_new_thread_defaults();
        let workspace = defaults.default_thread_env_mode;
        let view_workspace = if supported {
            let options = [
                (None, t.automatic),
                (Some(ThreadEnvMode::Local), t.folder),
                (Some(ThreadEnvMode::Worktree), t.worktree),
            ];
            let label = options
                .iter()
                .find(|(mode, _)| *mode == workspace)
                .map_or(t.unknown_value, |(_, label)| *label);
            let items = options
                .into_iter()
                .map(|(mode, label)| (label.to_owned(), mode == workspace, Change::Workspace(mode)))
                .collect();
            self.menu("new-thread-workspace", label, items, &server, cx)
        } else {
            muted(t.missing, cx)
        };
        let permissions = defaults.default_runtime_mode.as_deref();
        let locale = tern_ui::text::locale(cx);
        let view_permissions = if supported {
            let mut items = vec![(
                t.automatic.to_owned(),
                permissions.is_none(),
                Change::Permissions(None),
            )];
            items.extend(modes::RUNTIME_MODES.into_iter().map(|mode| {
                (
                    mode.label(locale).to_owned(),
                    Some(mode.id) == permissions,
                    Change::Permissions(Some(mode.id.to_owned())),
                )
            }));
            let label = permissions.map_or(t.automatic, |permissions| {
                modes::RUNTIME_MODES
                    .iter()
                    .find(|mode| mode.id == permissions)
                    .map_or(t.unknown_value, |mode| mode.label(locale))
            });
            self.menu("new-thread-permissions", label, items, &server, cx)
        } else {
            muted(t.missing, cx)
        };
        let label = config
            .environment
            .as_ref()
            .and_then(|env| env.label.as_deref())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| server.label());
        let no_model = None;
        let model_default = if supported {
            &defaults.default_model_selection
        } else {
            &no_model
        };
        let model_fallback = if supported {
            &defaults.fallback_model_selection
        } else {
            &no_model
        };
        v_flex()
            .child(muted(format!("{}  {label}", t.server), cx))
            .children(self.error.then(|| {
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(t.save_failed)
            }))
            .child(self.model_row(ModelRow::Default, model_default, models, &server, cx))
            .child(super::row(
                t.workspace,
                Some(t.workspace_help),
                view_workspace,
                cx,
            ))
            .child(self.model_row(ModelRow::Fallback, model_fallback, models, &server, cx))
            .child(super::row(
                t.permissions,
                Some(t.permissions_help),
                view_permissions,
                cx,
            ))
    }
}

fn muted(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(label.into())
        .into_any_element()
}
