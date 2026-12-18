//! The dialog that adds or edits an MCP server.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::mcp_servers::{Draft, Kind, Problem, Variable};
use tern_protocol::mcp::McpServerConfig;
use tern_ui::look::{self, Lucide};

use super::Host;
use super::text::{Text, text};

/// One variable's row: its fields, and whether its value is a secret.
struct VariableRow {
    name: Entity<InputState>,
    value: Entity<InputState>,
    sensitive: bool,
    /// The name a saved secret is stored under, while the server keeps one.
    saved: Option<String>,
}

pub(super) struct McpServerForm {
    /// What the form saves through.
    app: Rc<dyn Host>,
    /// The saved name of the server being edited, `None` for a new one.
    editing: Option<String>,
    /// The servers as saved, so a name is not taken twice.
    saved: BTreeMap<String, McpServerConfig>,
    name: Entity<InputState>,
    kind: Kind,
    command: Entity<InputState>,
    args: Entity<TextareaState>,
    url: Entity<InputState>,
    env: Vec<VariableRow>,
    headers: Vec<VariableRow>,
    enabled: bool,
    error: Option<SharedString>,
    saving: bool,
    _typing: Vec<Subscription>,
}

impl McpServerForm {
    pub(super) fn new(
        app: Rc<dyn Host>,
        editing: Option<String>,
        saved: BTreeMap<String, McpServerConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = editing
            .as_ref()
            .and_then(|name| Draft::from_saved(name, saved.get(name)?))
            .unwrap_or_default();
        let field = |value: &str, placeholder: &'static str, window: &mut Window, cx: &mut App| {
            let value = value.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let name = field(&draft.name, "linear", window, cx);
        let command = field(&draft.command, "npx", window, cx);
        let url = field(&draft.url, "https://mcp.example.com/mcp", window, cx);
        let args_text = draft.args.clone();
        let args = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("-y\n@scope/server")
                .default_value(args_text)
        });
        let mut typing = Vec::new();
        // A field typed into puts away the last complaint.
        for input in [&name, &command, &url] {
            typing.push(
                cx.subscribe(input, |form: &mut Self, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event
                        && form.error.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            );
        }
        let mut form = Self {
            app,
            editing,
            saved,
            name,
            kind: draft.kind,
            command,
            args,
            url,
            env: Vec::new(),
            headers: Vec::new(),
            enabled: draft.enabled,
            error: None,
            saving: false,
            _typing: typing,
        };
        form.env = draft
            .env
            .iter()
            .map(|variable| form.variable_row(variable, window, cx))
            .collect();
        form.headers = draft
            .headers
            .iter()
            .map(|variable| form.variable_row(variable, window, cx))
            .collect();
        form
    }

    fn variable_row(
        &self,
        variable: &Variable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VariableRow {
        let t = text(cx);
        let (name, value) = (variable.name.clone(), variable.value.clone());
        let saved = variable.saved.is_some();
        VariableRow {
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.variable_name)
                    .default_value(name)
            }),
            value: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(variable.sensitive)
                    .placeholder(if saved {
                        t.saved_value
                    } else {
                        t.variable_value
                    })
                    .default_value(value)
            }),
            sensitive: variable.sensitive,
            saved: variable.saved.clone(),
        }
    }

    fn rows(&self) -> &[VariableRow] {
        match self.kind {
            Kind::Stdio => &self.env,
            Kind::Http => &self.headers,
        }
    }

    fn rows_mut(&mut self) -> &mut Vec<VariableRow> {
        match self.kind {
            Kind::Stdio => &mut self.env,
            Kind::Http => &mut self.headers,
        }
    }

    fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.variable_row(&Variable::default(), window, cx);
        let focus = row.name.clone();
        self.rows_mut().push(row);
        focus.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_secret(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows_mut().get_mut(index) else {
            return;
        };
        row.sensitive = !row.sensitive;
        let sensitive = row.sensitive;
        row.value
            .update(cx, |input, cx| input.set_masked(sensitive, window, cx));
        cx.notify();
    }

    /// The form as a draft, from what its fields hold now.
    fn draft(&self, cx: &App) -> Draft {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let variables = |rows: &[VariableRow]| {
            rows.iter()
                .map(|row| Variable {
                    name: value(&row.name),
                    value: value(&row.value),
                    sensitive: row.sensitive,
                    saved: row.saved.clone(),
                })
                .collect()
        };
        Draft {
            name: value(&self.name),
            kind: self.kind,
            command: value(&self.command),
            args: self.args.read(cx).value().to_string(),
            url: value(&self.url),
            env: variables(&self.env),
            headers: variables(&self.headers),
            enabled: self.enabled,
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let t = text(cx);
        let patch = match self.draft(cx).patch(self.editing.as_deref(), &self.saved) {
            Ok(patch) => patch,
            Err(problem) => {
                self.error = Some(complaint(&problem, t).into());
                cx.notify();
                return;
            }
        };
        let Some(answer) = self.app.send(patch, cx) else {
            self.error = Some(t.connect.into());
            cx.notify();
            return;
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = super::outcome(answer.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some((text(cx).save_failed)(&error).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_kind(&self, cx: &Context<Self>) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        let options = [(Kind::Stdio, t.stdio), (Kind::Http, t.http)];
        h_flex()
            .child(
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background.opacity(0.5))
                    .children(options.into_iter().map(|(kind, label)| {
                        let chosen = kind == self.kind;
                        div()
                            .id(SharedString::from(format!("mcp-kind-{label}")))
                            .px_2p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .map(|this| {
                                if chosen {
                                    this.bg(theme.accent)
                                        .font_medium()
                                        .text_color(theme.accent_foreground)
                                } else {
                                    this.text_color(theme.muted_foreground)
                                        .hover(|this| this.text_color(theme.foreground))
                                }
                            })
                            .on_click(cx.listener(move |form, _, _, cx| {
                                if form.kind != kind {
                                    form.kind = kind;
                                    form.error = None;
                                    cx.notify();
                                }
                            }))
                            .child(label)
                    })),
            )
            .into_any_element()
    }

    fn render_variables(&self, cx: &Context<Self>) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        let add = match self.kind {
            Kind::Stdio => t.add_variable,
            Kind::Http => t.add_header,
        };
        v_flex()
            .gap_1p5()
            .children(self.rows().iter().enumerate().map(|(index, row)| {
                let secret = look::row_icon_button(
                    ("mcp-variable-secret", index),
                    Lucide::KeyRound,
                    if row.sensitive {
                        t.secret
                    } else {
                        t.not_secret
                    },
                )
                .selected(row.sensitive)
                .on_click(
                    cx.listener(move |form, _, window, cx| form.toggle_secret(index, window, cx)),
                );
                let remove = look::row_icon_button(
                    ("mcp-variable-remove", index),
                    Lucide::X,
                    t.remove_variable,
                )
                .on_click(cx.listener(move |form, _, _, cx| {
                    let rows = form.rows_mut();
                    if index < rows.len() {
                        rows.remove(index);
                        form.error = None;
                        cx.notify();
                    }
                }));
                h_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .child(Input::new(&row.name).small()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&row.value).small()),
                    )
                    .child(secret)
                    .child(remove)
            }))
            .child(
                h_flex().child(
                    Button::new("mcp-add-variable")
                        .ghost()
                        .xsmall()
                        .icon(Lucide::Plus)
                        .label(add)
                        .on_click(cx.listener(|form, _, window, cx| form.add_row(window, cx))),
                ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.variables_help),
            )
            .into_any_element()
    }
}

/// What the form says about `problem`.
fn complaint(problem: &Problem, t: &Text) -> String {
    match problem {
        Problem::NameEmpty => t.name_empty.to_owned(),
        Problem::NameInvalid => t.name_invalid.to_owned(),
        Problem::NameReserved => t.name_reserved.to_owned(),
        Problem::NameTaken => t.name_taken.to_owned(),
        Problem::CommandEmpty => t.command_empty.to_owned(),
        Problem::UrlEmpty => t.url_empty.to_owned(),
        Problem::VariableNameEmpty => t.variable_name_empty.to_owned(),
        Problem::VariableDuplicate(name) => (t.variable_duplicate)(name),
    }
}

impl Render for McpServerForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let theme = cx.theme();
        let section = |label: &'static str, help: Option<&'static str>, control: AnyElement| {
            v_flex()
                .gap_1p5()
                .child(div().text_xs().font_medium().child(label))
                .child(control)
                .children(help.map(|help| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(help)
                }))
        };
        let connection = match self.kind {
            Kind::Stdio => v_flex()
                .gap_3()
                .child(section(
                    t.command,
                    None,
                    Input::new(&self.command).into_any_element(),
                ))
                .child(section(
                    t.args,
                    Some(t.args_help),
                    Textarea::new(&self.args).into_any_element(),
                )),
            Kind::Http => v_flex().child(section(
                t.url,
                None,
                Input::new(&self.url).into_any_element(),
            )),
        };
        let variables_label = match self.kind {
            Kind::Stdio => t.env,
            Kind::Http => t.header_list,
        };
        let enabled = h_flex()
            .gap_4()
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(t.enabled))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.enabled_help),
                    ),
            )
            .child(
                Switch::new("mcp-server-enabled")
                    .checked(self.enabled)
                    .on_change(cx.listener(|form, on: &bool, _, cx| {
                        form.enabled = *on;
                        cx.notify();
                    })),
            );
        let error = self
            .error
            .clone()
            .map(|error| div().text_xs().text_color(theme.danger).child(error));
        // The dialog stays within the window; its fields scroll.
        let height = window.viewport_size().height * 0.7;
        v_flex()
            .id("mcp-server-form")
            .max_h(height)
            .overflow_y_scroll()
            // Room for a focused field's ring, which the scroll clips, with the
            // fields still lined up with the dialog's title.
            .m(px(-4.))
            .p_1()
            .gap_3()
            .child(section(
                t.name,
                Some(t.name_help),
                Input::new(&self.name).into_any_element(),
            ))
            .child(section(t.transport, None, self.render_kind(cx)))
            .child(connection)
            .child(section(variables_label, None, self.render_variables(cx)))
            .child(enabled)
            .children(error)
    }
}

/// Opens `form` as a centered dialog.
pub(super) fn open(form: Entity<McpServerForm>, window: &mut Window, cx: &mut App) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        let t = text(cx);
        let state = form.read(cx);
        let (title, confirm) = if state.editing.is_some() {
            (t.edit_title, t.save)
        } else {
            (t.new_title, t.create)
        };
        let saving = state.saving;
        let save = form.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title)
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("mcp-server-save")
                            .primary()
                            .label(confirm)
                            .loading(saving)
                            .disabled(saving)
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.save(window, cx))
                            }),
                    ),
            )
    });
}
