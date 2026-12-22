//! The model and modes of a thread, or of a new one, and their pickers.

use super::*;
use tern_composer::command;
use tern_providers_interface::provider_status::{self, NoticeKind};

impl Workspace {
    /// The model and modes of what `target` names: a thread, the new thread
    /// in a project, or the new subagent of a thread, which starts as a new
    /// thread in the thread's project would.
    pub(super) fn current_settings(
        &self,
        target: &Target,
    ) -> Option<(ModelSelection, String, String)> {
        match target {
            Target::Thread(id) => self
                .shell()
                .threads
                .iter()
                .find(|thread| &thread.id == id)
                .map(|thread| {
                    (
                        thread.model_selection.clone(),
                        thread.runtime_mode.clone(),
                        thread.interaction_mode.clone(),
                    )
                }),
            Target::Draft(project) => self.draft_settings(project, &self.draft_overrides),
            Target::NewSubagent(parent) => {
                let project = self
                    .shell()
                    .threads
                    .iter()
                    .find(|thread| &thread.id == parent)?
                    .project_id
                    .clone();
                let overrides = self.subagent_overrides.get(parent).cloned();
                self.draft_settings(&project, &overrides.unwrap_or_default())
            }
        }
    }

    pub(super) fn draft_settings(
        &self,
        project: &ProjectId,
        overrides: &new_thread::Overrides,
    ) -> Option<(ModelSelection, String, String)> {
        new_thread::resolve(
            self.shell(),
            project,
            overrides,
            self.server_config(),
            |model| self.model_options.restore(model, &self.models),
        )
    }

    pub(super) fn set_model(
        &mut self,
        target: Target,
        model: ModelSelection,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.model = Some(model),
            Target::NewSubagent(parent) => {
                self.subagent_overrides.entry(parent).or_default().model = Some(model)
            }
            Target::Thread(id) => {
                if let Some((current, _, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_model(id, &current, model)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_runtime_mode(&mut self, target: Target, mode: &str, cx: &mut Context<Self>) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.runtime_mode = Some(mode.to_owned()),
            Target::NewSubagent(parent) => {
                self.subagent_overrides
                    .entry(parent)
                    .or_default()
                    .runtime_mode = Some(mode.to_owned())
            }
            Target::Thread(id) => {
                if let Some((_, current, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_runtime_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_interaction_mode(
        &mut self,
        target: Target,
        mode: &str,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.interaction_mode = Some(mode.to_owned()),
            Target::NewSubagent(parent) => {
                self.subagent_overrides
                    .entry(parent)
                    .or_default()
                    .interaction_mode = Some(mode.to_owned())
            }
            Target::Thread(id) => {
                if let Some((_, _, current)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_interaction_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    /// The target of the pickers: the new thread on screen, else the
    /// selected thread.
    pub(super) fn settings_target(&self) -> Option<Target> {
        self.settings_target_in(Pane::Main)
    }

    /// What the controls of `pane`'s composer change: for the main view the
    /// thread or new thread it shows, and beside it the subagent the panel
    /// shows or starts, if it shows one.
    pub(super) fn settings_target_in(&self, pane: Pane) -> Option<Target> {
        match pane {
            Pane::Main => match (self.draft.clone(), self.selected.clone()) {
                (Some(project), _) => Some(Target::Draft(project)),
                (None, Some(thread)) => Some(Target::Thread(thread)),
                (None, None) => None,
            },
            Pane::Beside => self.beside_target.clone(),
        }
    }

    /// The plan toggle of the thread or new thread on screen, for the top
    /// bar, as an icon that stays filled while the plan mode is on. A change to a thread goes to the server and
    /// shows once the shell reports it.
    pub(super) fn render_settings(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = t(cx);
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)));
        let plan = settings
            .as_ref()
            .is_some_and(|(_, _, interaction)| interaction == modes::PLAN_INTERACTION_MODE);
        let plan_mode = current.is_some_and(|choice| choice.plan_mode);
        let workspace = cx.weak_entity();
        let plan_toggle = plan_mode.then(|| {
            let (workspace, target) = (workspace.clone(), target.clone());
            look::icon_button("plan-toggle", Lucide::ListTodo, t.plan_tooltip)
                .size(px(tern_panel_view::top_bar::BAR_BUTTON))
                .selected(plan)
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    let next = if plan {
                        modes::DEFAULT_INTERACTION_MODE
                    } else {
                        modes::PLAN_INTERACTION_MODE
                    };
                    let _ = workspace
                        .update(cx, |this, cx| this.set_interaction_mode(target, next, cx));
                })
        });
        h_flex().flex_none().gap_1().children(plan_toggle)
    }

    /// The runtime mode of the thread or new thread on screen, and the
    /// modes its provider supports.
    fn runtime_settings(&self, pane: Pane) -> Option<(Target, String, Vec<modes::RuntimeMode>)> {
        let target = self.settings_target_in(pane)?;
        let (model, runtime, _) = self.current_settings(&target)?;
        let current = self.models.iter().find(|choice| choice.is(&model));
        let runtime_modes =
            modes::runtime_modes(current.and_then(|choice| choice.runtime_modes.as_deref()));
        Some((target, runtime, runtime_modes))
    }

    /// The permission mode menu: each mode the provider supports, the
    /// current one checked.
    fn mode_menu(
        &self,
        pane: Pane,
        workspace: WeakEntity<Self>,
        locale: Locale,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let settings = self.runtime_settings(pane);
        move |menu, _, _| {
            let Some((target, runtime, runtime_modes)) = settings.clone() else {
                return menu;
            };
            runtime_modes.iter().fold(menu, |menu, mode| {
                let (workspace, target, id) = (workspace.clone(), target.clone(), mode.id);
                menu.item(
                    PopupMenuItem::new(mode.label(locale))
                        .checked(mode.id == runtime)
                        .on_click(move |_, _, cx| {
                            let target = target.clone();
                            let _ = workspace
                                .update(cx, |this, cx| this.set_runtime_mode(target, id, cx));
                        }),
                )
            })
        }
    }

    /// The permission mode control in the composer: a shield that says how
    /// much the agent may do alone, opening the runtime mode menu.
    pub(super) fn render_mode_control(
        &self,
        pane: Pane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.settings_target_in(pane)?;
        let locale = text::locale(cx);
        let runtime = self.runtime_settings(pane).map(|(_, runtime, _)| runtime);
        let label =
            modes::runtime_mode_label(runtime.as_deref().unwrap_or_default(), locale).to_owned();
        let opened = cx.weak_entity();
        let control = look::icon_button("mode-picker", mode_icon(runtime.as_deref()), label)
            .disabled(runtime.is_none());
        // The shortcut opens the main view's.
        let control = match pane {
            Pane::Main => control
                .track_focus(&self.mode_picker_focus)
                .dropdown_menu_with_anchor(
                    Anchor::BottomLeft,
                    self.mode_menu(pane, opened.clone(), locale),
                )
                .on_open_change(picker_opened(&opened, Picker::Mode))
                .into_any_element(),
            Pane::Beside => control
                .dropdown_menu_with_anchor(Anchor::BottomLeft, self.mode_menu(pane, opened, locale))
                .into_any_element(),
        };
        Some(control)
    }

    /// The permission mode in the model picker's bar: its mark, its name and
    /// a chevron, opening the same menu as the composer's shield.
    pub(super) fn render_mode_menu_button(
        &self,
        pane: Pane,
        workspace: &WeakEntity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        let (_, runtime, _) = self.runtime_settings(pane)?;
        let locale = text::locale(cx);
        let t = t(cx);
        let label = modes::runtime_mode_label(&runtime, locale).to_owned();
        let muted = cx.theme().muted_foreground;
        let button = Button::new("picker-mode")
            .ghost()
            .small()
            .tooltip((t.permissions_mode)(&label))
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(mode_icon(Some(&runtime))).size_3p5())
                    .child(label)
                    .child(Icon::new(Lucide::ChevronUp).size_3()),
            )
            .dropdown_menu_with_anchor(
                Anchor::BottomRight,
                self.mode_menu(pane, workspace.clone(), locale),
            );
        Some(button.into_any_element())
    }

    /// The commands and skills of the provider the composer sends to, for
    /// its `/` menu.
    /// Beside the thread, a side chat has the thread's provider, and a
    /// subagent its own.
    pub(super) fn command_catalog(&self, pane: Pane) -> CommandCatalog {
        let target = self
            .settings_target_in(pane)
            .or_else(|| self.settings_target());
        let provider = target.and_then(|target| {
            let (selection, _, _) = self.current_settings(&target)?;
            let instance = selection.0.get("instanceId")?.as_str()?.to_owned();
            let config = self.servers.active()?.config.as_ref()?;
            config
                .providers
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let Some(provider) = provider else {
            return CommandCatalog::default();
        };
        let folder = self.composer_folder();
        let catalog = tern_composer::composer_menu::catalog(provider, folder.as_deref());
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut skills = catalog.skills.to_vec();
        #[cfg(debug_assertions)]
        skills.extend(crate::thread_view::debug_mcp_skills());
        CommandCatalog {
            commands: catalog.commands.to_vec(),
            skills,
        }
    }

    /// The notice above the composer when the provider it sends to cannot
    /// run: why, what to do, and a button that checks again. Sending stays
    /// open, as upstream leaves it, and the server says why it failed.
    ///
    /// Ported from `ProviderStatusBanner` in
    /// `upstream/apps/web/src/components/chat/ProviderStatusBanner.tsx`.
    pub(super) fn render_provider_notice(
        &self,
        pane: Pane,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.settings_target_in(pane)?;
        let selection = self
            .current_settings(&target)
            .map(|(selection, _, _)| selection);
        let notice = provider_status::notice(
            self.providers(),
            selection.as_ref(),
            matches!(target, Target::Draft(_) | Target::NewSubagent(_)),
        )?;
        let t = tern_providers_view::text::t(cx);
        let theme = cx.theme();
        let (icon, color) = match notice.kind {
            NoticeKind::Limited => (Lucide::TriangleAlert, theme.warning),
            _ => (Lucide::CircleAlert, theme.danger),
        };
        let title = (t.provider_notice_title)(notice.kind, &notice.provider);
        // A failed check carries the server's own reason, which says more
        // than ours. A sign-in or install has one thing to do.
        let hint = match (notice.kind, notice.detail) {
            (NoticeKind::Unavailable | NoticeKind::Limited, Some(detail)) => detail,
            (kind, _) => (t.provider_notice_hint)(kind, &notice.provider),
        };
        let instance = notice.instance_id;
        let refresh = Button::new("refresh-providers")
            .ghost()
            .small()
            .icon(Icon::new(Lucide::RefreshCw).size_3p5())
            .label(t.refresh_providers)
            .loading(self.providers_refreshing)
            .disabled(self.providers_refreshing || self.backend().is_none())
            .on_click(
                cx.listener(move |this, _, _, cx| this.refresh_providers(instance.clone(), cx)),
            );
        let notice = h_flex()
            .id("provider-notice")
            .gap_2()
            .pl_3()
            .pr_1p5()
            .py_2()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_xs()
            .child(Icon::new(icon).size_3p5().flex_none().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .text_xs()
                    .child(div().font_medium().child(title))
                    .child(div().text_color(theme.muted_foreground).child(hint)),
            )
            .child(div().flex_none().child(refresh));
        Some(notice.into_any_element())
    }

    /// Asks the active server to check `instance` again, or every provider.
    fn refresh_providers(&mut self, instance: Option<String>, cx: &mut Context<Self>) {
        if let Some(backend) = self.backend() {
            backend.refresh_providers(instance);
            self.providers_refreshing = true;
            cx.notify();
        }
    }

    /// Takes in how a check of the providers ended. What it found arrives
    /// on the config stream.
    pub(super) fn providers_refreshed(
        &mut self,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        self.providers_refreshing = false;
        if let Err(error) = result {
            self.error = Some(error.into());
        }
        cx.notify();
    }
}

/// The mark of runtime mode `id`.
fn mode_icon(id: Option<&str>) -> Lucide {
    match id {
        Some("approval-required") => Lucide::ShieldCheck,
        Some("full-access") => Lucide::ShieldAlert,
        _ => Lucide::Shield,
    }
}

/// Keeps which picker is open, so its shortcut closes it again, and puts
/// focus back where it was once a picker a shortcut opened closes.
pub(super) fn picker_opened(
    workspace: &WeakEntity<Workspace>,
    picker: Picker,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let workspace = workspace.clone();
    move |open, window, cx| {
        // The workspace outlives its pickers.
        let _ = workspace.update(cx, |this, cx| {
            if *open {
                this.open_picker = Some(picker);
                return;
            }
            if this.open_picker == Some(picker) {
                this.open_picker = None;
            }
            // A shortcut left focus on the trigger; give it back.
            let trigger = match picker {
                // The popover gives focus back itself.
                Picker::Model => return,
                Picker::Mode => &this.mode_picker_focus,
                Picker::Workspace => &this.git.workspace_focus,
            };
            if let Some(before) = this.focus_before_picker.take()
                && trigger.is_focused(window)
            {
                before.focus(window, cx);
            }
        });
    }
}
