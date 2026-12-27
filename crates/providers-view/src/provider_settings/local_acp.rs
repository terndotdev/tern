//! Locally installed ACP programs. A path is only proposed until the person
//! approves the command. The editor is bound to the original server and row.

use super::*;
use gpui_kit::component::Sizable as _;
use settings::local_acp::{self as acp, Draft, Error, Variable};
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_ui::surfaces;

fn words(cx: &App) -> &'static crate::text::LocalAcp {
    &t(cx).local_acp
}

pub(super) fn section(
    view: &ProvidersView,
    state: &ProvidersState,
    cx: &mut Context<ProvidersView>,
) -> AnyElement {
    let text = words(cx);
    let add = |omp, label: &'static str| {
        let server = AccountServer::local_agent(state, None);
        Button::new(if omp { "acp-omp" } else { "acp-add" })
            .outline()
            .small()
            .label(label)
            .on_click(move |_, window, cx| {
                open(server.clone(), None, omp, false, window, cx);
            })
    };
    v_flex()
        .mt_2()
        .gap_3()
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_sm().font_medium().child(text.heading))
                        .child(help_text(text.intro, cx)),
                )
                .child(add(true, text.omp))
                .child(add(false, text.add).icon(Lucide::Plus)),
        )
        .children(
            state
                .saved
                .iter()
                .filter(|(_, entry)| acp::local(entry))
                .map(|(id, entry)| agent(view, state, id, entry, cx))
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

fn agent(
    view: &ProvidersView,
    state: &ProvidersState,
    id: &str,
    entry: &Value,
    cx: &mut Context<ProvidersView>,
) -> AnyElement {
    let provider = settings::provider(state.providers.as_deref().unwrap_or_default(), id);
    let enabled = acp::enabled(entry);
    let target = AccountServer::local_agent(state, Some(id));
    let refreshing = state.refreshing.contains(id);
    let action = |name: &str| SharedString::from(format!("acp-{name}-{id}"));
    let refresh = look::icon_button(action("refresh"), Lucide::RefreshCw, pt(cx).refresh)
        .loading(refreshing)
        .disabled(!enabled || refreshing)
        .on_click({
            let (id, target) = (id.to_owned(), target.clone());
            move |_, _, cx| {
                if target.current(cx).is_some() {
                    host::refresh_provider(
                        id.clone(),
                        RefreshProvidersInput::status(Some(id.clone())),
                        cx,
                    );
                }
            }
        });
    let edit = look::icon_button(action("edit"), Lucide::Pencil, words(cx).edit).on_click({
        let (id, target) = (id.to_owned(), target.clone());
        move |_, window, cx| open(target.clone(), Some(id.clone()), false, false, window, cx)
    });
    let remove = look::icon_button(action("remove"), Lucide::Trash, t(cx).remove).on_click({
        let (id, target) = (id.to_owned(), target.clone());
        move |_, window, cx| {
            let (id, target) = (id.clone(), target.clone());
            window.open_alert_dialog(cx, move |alert, _, cx| {
                let (id, target) = (id.clone(), target.clone());
                surfaces::alert(alert, cx)
                    .title(words(cx).remove)
                    .description(words(cx).remove_body)
                    .ok_text(t(cx).remove)
                    .cancel_text(t(cx).cancel)
                    .ok_variant(ButtonVariant::Danger)
                    .show_cancel(true)
                    .on_ok(move |_, _, cx| {
                        target.send(AccountRequest::Remove(id.clone()), cx);
                        true
                    })
            });
        }
    });
    let switch = Switch::new(action("enabled"))
        .checked(enabled)
        .tooltip(words(cx).enable)
        .on_change({
            let id = id.to_owned();
            move |on, window, cx| {
                if *on {
                    open(target.clone(), Some(id.clone()), false, true, window, cx);
                } else if let Some(value) = target
                    .current(cx)
                    .and_then(|s| s.saved.get(&id))
                    .and_then(acp::disabled)
                {
                    target.send(AccountRequest::Update(id.clone(), value), cx);
                }
            }
        });
    let unavailable = enabled && provider.is_some_and(|p| !p.installed);
    let status = if unavailable {
        words(cx).invalid_path
    } else {
        navigation::status_text(settings::status(provider, enabled), pt(cx))
    };
    saved_account_list(cx)
        .child(
            h_flex()
                .w_full()
                .px_4()
                .py_3()
                .gap_2()
                .child(provider_icon(Some("acpRegistry"), 18., cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .truncate()
                                .child(acp::label(entry).to_owned()),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(navigation::status_dot(
                                    if unavailable {
                                        Tone::Error
                                    } else {
                                        settings::tone(provider, enabled)
                                    },
                                    cx,
                                ))
                                .child(status),
                        ),
                )
                .child(refresh)
                .child(edit)
                .child(remove)
                .child(switch),
        )
        .children(
            provider
                .filter(|p| enabled && p.installed)
                .map(|p| view.models_row(id, p, cx)),
        )
        .into_any_element()
}

type Field = Entity<InputState>;

enum Environment {
    Saved(Value),
    New(Field, Field),
}

struct Editor {
    server: AccountServer,
    editing: Option<String>,
    name: Field,
    path: Field,
    args: Vec<Field>,
    environment: Vec<Environment>,
    enabled: bool,
    missing: bool,
    error: Option<SharedString>,
    saving: bool,
}

fn input(value: String, window: &mut Window, cx: &mut App) -> Field {
    cx.new(|cx| InputState::new(window, cx).default_value(value))
}

fn open(
    server: AccountServer,
    editing: Option<String>,
    omp: bool,
    enable: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(state) = server.current(cx) else {
        return;
    };
    let draft = match &editing {
        Some(id) => {
            let Some(entry) = state.saved.get(id) else {
                return;
            };
            match Draft::edit(entry) {
                Ok(draft) => draft,
                Err(error) => {
                    window.open_alert_dialog(cx, move |alert, _, cx| {
                        surfaces::alert(alert, cx)
                            .title(words(cx).edit)
                            .description(problem(error, cx))
                    });
                    return;
                }
            }
        }
        None => Draft::new(omp),
    };
    let form = cx.new(|cx| {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(words(cx).path)
                .default_value(draft.path)
        });
        let name = input(draft.name, window, cx);
        let args = draft
            .args
            .into_iter()
            .map(|arg| input(arg, window, cx))
            .collect();
        let environment = draft
            .variables
            .into_iter()
            .filter_map(|row| match row {
                Variable::Saved(row) => Some(Environment::Saved(row)),
                Variable::New(..) => None,
            })
            .collect();
        Editor {
            server,
            editing,
            name,
            path,
            args,
            environment,
            enabled: enable || draft.enabled,
            missing: false,
            error: None,
            saving: false,
        }
    });
    if omp {
        form.update(cx, |form, cx| form.detect(window, cx));
    }
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        let state = form.read(cx);
        let text = words(cx);
        let title = if omp {
            text.omp
        } else if state.editing.is_some() {
            text.edit
        } else {
            text.add
        };
        let save = form.clone();
        surfaces::dialog(dialog, title, form.clone(), cx)
            .on_ok(|_, _, _| false)
            .footer(surfaces::form_footer(
                state.error.clone(),
                t(cx).cancel,
                Button::new("acp-save")
                    .primary()
                    .label(if state.enabled { text.run } else { text.save })
                    .loading(state.saving)
                    .disabled(state.saving)
                    .on_click(move |_, window, cx| {
                        save.update(cx, |form, cx| form.save(window, cx))
                    }),
                cx,
            ))
    });
}

fn problem(error: Error, cx: &App) -> &'static str {
    let text = words(cx);
    match error {
        Error::Path => text.invalid_path,
        Error::Argument => text.invalid_arg,
        Error::Variable => text.invalid_env,
        Error::Changed => text.changed,
    }
}

impl Editor {
    fn detect(&self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async { acp::omp_path(std::env::var("PATH").ok().as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let path = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.path.read(cx).value().is_empty() && !this.saving {
                    if let Some(path) = path {
                        this.path
                            .update(cx, |field, cx| field.set_value(path, window, cx));
                    } else {
                        this.missing = true;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(words(cx).command.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Ok(path) = path.into_os_string().into_string() {
                    this.path
                        .update(cx, |field, cx| field.set_value(path, window, cx));
                    this.missing = false;
                    this.error = None;
                } else {
                    this.error = Some(words(cx).invalid_path.into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(state) = self.server.current(cx) else {
            self.error = Some(words(cx).changed.into());
            cx.notify();
            return;
        };
        let previous = self
            .editing
            .as_ref()
            .and_then(|id| state.saved.get(id))
            .cloned();
        let read = |field: &Field| field.read(cx).value().to_string();
        let draft = Draft {
            name: read(&self.name),
            path: read(&self.path),
            args: self.args.iter().map(read).collect(),
            variables: self
                .environment
                .iter()
                .map(|row| match row {
                    Environment::Saved(row) => Variable::Saved(row.clone()),
                    Environment::New(name, value) => Variable::New(read(name), read(value)),
                })
                .collect(),
            enabled: self.enabled,
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { draft.settings(previous.as_ref()) });
        cx.spawn_in(window, async move |this, cx| {
            let settings = task.await;
            let Ok(Some(answer)) = this.update_in(cx, |this, _, cx| {
                let result = settings.and_then(|value| {
                    let request = match &this.editing {
                        Some(id) => AccountRequest::Update(id.clone(), value),
                        None => AccountRequest::Add(acp::fresh_id(), value),
                    };
                    this.server.send(request, cx).ok_or(Error::Changed)
                });
                match result {
                    Ok(answer) => Some(answer),
                    Err(error) => {
                        this.error = Some(problem(error, cx).into());
                        this.saving = false;
                        cx.notify();
                        None
                    }
                }
            }) else {
                return;
            };
            let saved = matches!(answer.await, Ok(Ok(())));
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if saved {
                    window.close_dialog(cx);
                } else {
                    this.error = Some(words(cx).failed.into());
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = words(cx);
        let group = |label: &'static str| {
            v_flex()
                .w_full()
                .flex_none()
                .gap_1p5()
                .child(div().text_sm().font_medium().child(label))
        };
        let saving = self.saving;
        let field = |state: &Field| {
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(state).disabled(saving))
        };
        let path = group(text.command)
            .child(
                h_flex().gap_2().child(field(&self.path)).child(
                    Button::new("acp-choose")
                        .outline()
                        .label(t(cx).choose_ellipsis)
                        .disabled(saving)
                        .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                ),
            )
            .children(
                (self.missing && self.path.read(cx).value().is_empty())
                    .then(|| help_text(text.missing, cx)),
            );
        let arguments = group(text.args)
            .children(self.args.iter().enumerate().map(|(index, arg)| {
                h_flex().gap_2().child(field(arg)).child(
                    look::icon_button(("acp-drop-arg", index), Lucide::Trash, t(cx).remove)
                        .disabled(saving)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.args.remove(index);
                            cx.notify();
                        })),
                )
            }))
            .child(
                h_flex().child(
                    Button::new("acp-arg")
                        .ghost()
                        .small()
                        .icon(Lucide::Plus)
                        .label(text.argument)
                        .disabled(saving)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let arg = input(String::new(), window, cx);
                            arg.focus_handle(cx).focus(window, cx);
                            this.args.push(arg);
                            cx.notify();
                        })),
                ),
            );
        let environment = group(text.env)
            .children(self.environment.iter().enumerate().map(|(index, row)| {
                let fields = match row {
                    Environment::Saved(row) => h_flex()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(row["name"].as_str().unwrap_or_default().to_owned()),
                        )
                        .child(help_text(text.kept, cx)),
                    Environment::New(name, value) => h_flex()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(field(name))
                        .child(field(value)),
                };
                h_flex().gap_2().child(fields).child(
                    look::icon_button(("acp-drop-var", index), Lucide::Trash, t(cx).remove)
                        .disabled(saving)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.environment.remove(index);
                            cx.notify();
                        })),
                )
            }))
            .child(
                h_flex().child(
                    Button::new("acp-var")
                        .ghost()
                        .small()
                        .icon(Lucide::Plus)
                        .label(text.variable)
                        .disabled(saving)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let name =
                                cx.new(|cx| InputState::new(window, cx).placeholder(text.key));
                            let value = cx.new(|cx| {
                                InputState::new(window, cx)
                                    .placeholder(text.value)
                                    .masked(true)
                            });
                            name.focus_handle(cx).focus(window, cx);
                            this.environment.push(Environment::New(name, value));
                            cx.notify();
                        })),
                ),
            );
        let enabled = v_flex()
            .gap_2()
            .flex_none()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_sm().font_medium().child(text.enable))
                    .child(
                        Switch::new("acp-enabled")
                            .checked(self.enabled)
                            .disabled(saving)
                            .on_change(cx.listener(|this, on, _, cx| {
                                this.enabled = *on;
                                cx.notify();
                            })),
                    ),
            )
            .child(help_text(text.notice, cx));
        surfaces::form_body(
            "acp-fields",
            [
                group(text.name)
                    .child(Input::new(&self.name).disabled(saving))
                    .into_any_element(),
                path.into_any_element(),
                arguments.into_any_element(),
                environment.into_any_element(),
                enabled.into_any_element(),
            ],
            window,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AccountServer, ProvidersShown, ProvidersState, Value};
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_local_command_is_bound_to_the_original_settings_and_connection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut state = ProvidersState {
                origin: "local".into(),
                connected: true,
                local: true,
                providers: Some(Vec::new()),
                ..ProvidersState::default()
            };
            state.saved.insert("work".into(),serde_json::json!({
                "driver":"acpRegistry","config":{"source":"local","commandPath":"/example/agent"}
            }));
            ProvidersShown::publish(state.clone(), cx);
            let shown = cx.global::<ProvidersShown>().0.as_ref().unwrap();
            let add = AccountServer::local_agent(shown, None);
            let edit = AccountServer::local_agent(shown, Some("work"));
            assert!(edit.current(cx).is_some());
            state.saved.get_mut("work").unwrap()["enabled"] = Value::Bool(false);
            ProvidersShown::publish(state.clone(), cx);
            assert!(edit.current(cx).is_none());
            assert!(add.current(cx).is_some());
            state.local = false;
            ProvidersShown::publish(state.clone(), cx);
            assert!(add.current(cx).is_none());
            state.origin = "other".into();
            state.local = true;
            ProvidersShown::publish(state, cx);
            assert!(add.current(cx).is_none());
        });
    }
}
