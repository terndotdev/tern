//! The settings page shared by server and project defaults.

use super::*;
use crate::settings_page::row as setting_row;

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
        let (target, project, supported) = if let Some(target) = &self.project {
            let Some(project) = workspace::project_thread_settings(target, cx) else {
                return v_flex().pt_2().child(muted(t.project_missing, cx));
            };
            (
                Target::Project(target.clone()),
                Some(project),
                config.supports_project_thread_defaults(),
            )
        } else {
            (
                Target::Server(server.clone()),
                None,
                config.supports_new_thread_defaults(),
            )
        };
        let blank = NewThreadDefaults::default();
        let defaults = if supported {
            &config.settings.new_thread_defaults
        } else {
            &blank
        };
        let reset_label = if project.is_some() {
            t.inherit
        } else {
            t.automatic
        };
        let project_workspace = project.and_then(|project| project.default_thread_env_mode);
        let workspace = project_workspace.or(defaults.default_thread_env_mode);
        let chosen_workspace = if project.is_some() {
            project_workspace
        } else {
            workspace
        };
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
                .map(|(mode, label)| {
                    let label = if mode.is_none() { reset_label } else { label };
                    (
                        label.to_owned(),
                        mode == chosen_workspace,
                        Change::Workspace(mode),
                    )
                })
                .collect();
            let control = self.menu("new-thread-workspace", label, items, &target, cx);
            with_source(control, project, project_workspace.is_some(), cx)
        } else {
            muted(t.missing, cx)
        };
        let project_permissions =
            project.and_then(|project| project.default_runtime_mode.as_deref());
        let permissions = project_permissions.or(defaults.default_runtime_mode.as_deref());
        let chosen_permissions = if project.is_some() {
            project_permissions
        } else {
            permissions
        };
        let locale = tern_ui::text::locale(cx);
        let view_permissions = if supported {
            let mut items = vec![(
                reset_label.to_owned(),
                chosen_permissions.is_none(),
                Change::Permissions(None),
            )];
            items.extend(modes::RUNTIME_MODES.into_iter().map(|mode| {
                (
                    mode.label(locale).to_owned(),
                    Some(mode.id) == chosen_permissions,
                    Change::Permissions(Some(mode.id.to_owned())),
                )
            }));
            let label = permissions.map_or(t.automatic, |permissions| {
                modes::RUNTIME_MODES
                    .iter()
                    .find(|mode| mode.id == permissions)
                    .map_or(t.unknown_value, |mode| mode.label(locale))
            });
            let control = self.menu("new-thread-permissions", label, items, &target, cx);
            with_source(control, project, project_permissions.is_some(), cx)
        } else {
            muted(t.missing, cx)
        };
        // Server-wide only, and only on servers that send it.
        let view_enforce = project.is_none().then(|| {
            let control = match defaults.enforce_new_thread_defaults_for_agents {
                Some(enforced) if supported => {
                    let target = target.clone();
                    Switch::new("new-thread-enforce-for-agents")
                        .checked(enforced)
                        .disabled(self.saving)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            this.save(target.clone(), Change::EnforceForAgents(*checked), cx)
                        }))
                        .into_any_element()
                }
                _ => muted(t.missing, cx),
            };
            setting_row(
                t.enforce_for_agents,
                Some(t.enforce_for_agents_help),
                control,
                cx,
            )
        });
        let label = config
            .environment
            .as_ref()
            .and_then(|env| env.label.as_deref())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| server.label());
        let model_row = |row| {
            if supported {
                self.model_row(row, defaults, models, &target, project, cx)
            } else {
                let (name, help) = match row {
                    ModelRow::Default => (
                        t.model,
                        if project.is_some() {
                            t.project_model_help
                        } else {
                            t.model_help
                        },
                    ),
                    ModelRow::Fallback => (t.fallback, t.fallback_help),
                };
                setting_row(name, Some(help), muted(t.missing, cx), cx)
            }
        };
        v_flex()
            .children(project.map(|project| {
                v_flex()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(project.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .child(muted(project.workspace_root.clone(), cx)),
                    )
            }))
            .child(muted(format!("{}  {label}", t.server), cx))
            .children(self.error.then(|| {
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(t.save_failed)
            }))
            .child(model_row(ModelRow::Default))
            .child(setting_row(
                t.workspace,
                Some(t.workspace_help),
                view_workspace,
                cx,
            ))
            .child(model_row(ModelRow::Fallback))
            .child(setting_row(
                t.permissions,
                Some(t.permissions_help),
                view_permissions,
                cx,
            ))
            .children(view_enforce)
    }
}
