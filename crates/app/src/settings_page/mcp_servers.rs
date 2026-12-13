//! The MCP servers the active server adds to every agent session
//! (`serverSettings.mcpServers`): listed, added, edited, switched and deleted,
//! each with where its sign-in is when an agent asked for one.

mod draft;
mod form;
mod text;

use std::collections::{BTreeMap, HashSet};

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::mcp::{Asked, NoticeState};
use tern_core::RpcError;
use tern_protocol::mcp::{McpServerConfig, McpTransport};
use tern_protocol::server::{ServerSettings, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_protocol::thread::McpStartupFailure;
use tern_ui::look::{self, Lucide, Spinner};
use tokio::sync::oneshot;

use crate::workspace::{self, McpSignIns, ServerSettingsShown, source_control_backend};

pub(super) use text::text;

pub(super) struct McpServersView {
    /// Servers with a change on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why the last change failed.
    error: Option<SharedString>,
    _settings: Subscription,
    _sign_ins: Subscription,
    _prefs: Subscription,
}

impl McpServersView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            busy: HashSet::new(),
            error: None,
            _settings: cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify()),
            _sign_ins: cx.observe_global::<McpSignIns>(|_, cx| cx.notify()),
            _prefs: cx.observe_global::<crate::prefs::Prefs>(|_, cx| cx.notify()),
        }
    }

    /// Opens the form for a new server, or to edit the one saved as `name`.
    fn open_form(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = servers(cx).cloned().unwrap_or_default();
        let form = cx.new(|cx| form::McpServerForm::new(name, saved, window, cx));
        form::open(form, window, cx);
    }

    /// Sends `patch` for `name`, and shows why it failed if it does.
    fn change(
        &mut self,
        name: String,
        patch: BTreeMap<String, Option<McpServerConfig>>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = send(patch, cx) else {
            return;
        };
        self.error = None;
        self.busy.insert(name.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = outcome(answer.await);
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&name);
                if let Err(error) = result {
                    this.error = Some((text(cx).save_failed)(&error).into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn switch(&mut self, name: &str, config: &McpServerConfig, on: bool, cx: &mut Context<Self>) {
        // The patch replaces the server whole. Its saved secrets go back
        // redacted, as they came, which keeps them.
        let config = McpServerConfig {
            enabled: on,
            ..config.clone()
        };
        let patch = BTreeMap::from([(name.to_owned(), Some(config))]);
        self.change(name.to_owned(), patch, cx);
    }

    fn confirm_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (name, view, t) = (name.clone(), view.clone(), text(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_title)
                .description((t.delete_body)(&name))
                .ok_text(t.delete)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let patch = BTreeMap::from([(name.clone(), None)]);
                    let name = name.clone();
                    // The settings page outlives its dialogs.
                    let _ = view.update(cx, |view, cx| view.change(name, patch, cx));
                    true
                })
        });
    }

    fn render_server(
        &self,
        name: &str,
        config: &McpServerConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let busy = self.busy.contains(name);
        let editable = !matches!(config.transport, McpTransport::Other);
        let request = workspace::mcp_sign_in_request(name, cx);
        let (icon, summary) = match &config.transport {
            McpTransport::Stdio { command, args, env } => {
                let line = std::iter::once(command.as_str())
                    .chain(args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ");
                let count = (!env.is_empty()).then(|| (t.variables)(env.len()));
                (Lucide::Terminal, (line, count))
            }
            McpTransport::Http { url, headers } => {
                let count = (!headers.is_empty()).then(|| (t.headers)(headers.len()));
                (Lucide::Globe, (url.clone(), count))
            }
            McpTransport::Other => (Lucide::Unplug, (t.unsupported.to_owned(), None)),
        };
        let view = cx.weak_entity();
        let menu_name = name.to_owned();
        let signed_in = matches!(request, Some((_, NoticeState::SignedIn)));
        let again = request.as_ref().map(|(asked, _)| asked.clone());
        let menu = Button::new(SharedString::from(format!("mcp-server-menu-{name}")))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(t.actions)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = text(cx);
                let (edit_view, edit_name) = (view.clone(), menu_name.clone());
                let (delete_view, delete_name) = (view.clone(), menu_name.clone());
                let again = again.clone();
                menu.item(
                    PopupMenuItem::new(t.edit)
                        .icon(Lucide::Pencil)
                        .disabled(!editable)
                        .on_click(move |_, window, cx| {
                            let name = edit_name.clone();
                            let _ = edit_view
                                .update(cx, |view, cx| view.open_form(Some(name), window, cx));
                        }),
                )
                .when(signed_in, |menu| {
                    menu.item(
                        PopupMenuItem::new(t.sign_in_again)
                            .icon(Lucide::KeyRound)
                            .on_click(move |_, window, cx| {
                                if let Some(request) = again.clone() {
                                    workspace::sign_in_from_settings(request, window, cx);
                                }
                            }),
                    )
                })
                .separator()
                .item(PopupMenuItem::new(t.delete).icon(Lucide::Trash).on_click(
                    move |_, window, cx| {
                        let name = delete_name.clone();
                        let _ = delete_view
                            .update(cx, |view, cx| view.confirm_delete(&name, window, cx));
                    },
                ))
            });
        let switch_name = name.to_owned();
        let switch_config = config.clone();
        let switch = Switch::new(SharedString::from(format!("mcp-server-enabled-{name}")))
            .checked(config.enabled)
            .disabled(busy || !editable)
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                this.switch(&switch_name, &switch_config, *on, cx)
            }));
        let (sign_in_line, sign_in_action) = request
            .map(|(asked, state)| sign_in_status(name, asked, state, cx))
            .map_or((None, None), |status| (Some(status.line), status.action));
        let theme = cx.theme();
        let edit_name = name.to_owned();
        h_flex()
            .id(SharedString::from(format!("mcp-server-{name}")))
            .w_full()
            .min_h(px(64.))
            .gap_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .when(editable, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_form(Some(edit_name.clone()), window, cx)
                    }))
            })
            .child(
                div()
                    .flex_none()
                    .self_start()
                    .pt_0p5()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(icon).size_4()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(name.to_owned()),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(summary.0),
                            )
                            .children(summary.1.map(|count| div().flex_none().child(count))),
                    )
                    .children(sign_in_line),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    // A click on a control is not a click on the row.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(sign_in_action)
                    .child(switch)
                    .child(menu),
            )
            .into_any_element()
    }
}

/// Where a server's sign-in is, under its name, and the button that signs
/// it in when it needs to.
struct SignInStatus {
    line: AnyElement,
    action: Option<AnyElement>,
}

fn sign_in_status(name: &str, asked: Asked, state: NoticeState, cx: &App) -> SignInStatus {
    let t = text(cx);
    let theme = cx.theme();
    let mark = |color: Hsla| div().flex_none().size_1p5().rounded_full().bg(color);
    let line = h_flex().gap_1p5().text_xs();
    let (line, action) = match state {
        NoticeState::Needed => (
            line.text_color(theme.warning)
                .child(mark(theme.warning))
                .child(t.sign_in_needed)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(t.sign_in_help),
                ),
            Some(t.sign_in),
        ),
        NoticeState::Running => (
            line.text_color(theme.muted_foreground)
                .child(Spinner::new().xsmall())
                .child(t.signing_in),
            None,
        ),
        NoticeState::Failed(message) => (
            line.text_color(theme.danger)
                .child(mark(theme.danger))
                .child(div().flex_none().child(t.sign_in_failed))
                .child(div().min_w_0().truncate().child(message)),
            Some(t.try_again),
        ),
        NoticeState::SignedIn => (
            line.text_color(theme.success)
                .child(Icon::new(Lucide::Check).size_3())
                .child(t.signed_in),
            None,
        ),
    };
    let action = action.map(|label| {
        look::row_button(
            SharedString::from(format!("mcp-server-sign-in-{name}")),
            Lucide::KeyRound,
            label,
        )
        .on_click(move |_, window, cx| workspace::sign_in_from_settings(asked.clone(), window, cx))
        .into_any_element()
    });
    SignInStatus {
        line: line.into_any_element(),
        action,
    }
}

impl Render for McpServersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let saved = servers(cx).cloned();
        let connected = saved.is_some() && source_control_backend(cx).is_some();
        let add = Button::new("mcp-server-add")
            .primary()
            .small()
            .icon(IconName::Plus)
            .label(t.add)
            .disabled(!connected)
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)));
        let theme = cx.theme();
        let error = self.error.clone().map(|error| {
            div()
                .w_full()
                .py_2()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
        });
        let placeholder = |element: Div| div().w_full().h(px(240.)).child(element);
        let body = match saved.filter(|_| connected) {
            None => {
                placeholder(look::empty_state(Lucide::Plug, t.connect, None, cx)).into_any_element()
            }
            Some(saved) if saved.is_empty() => placeholder(look::empty_state(
                Lucide::Plug,
                t.none,
                Some(t.none_hint.into()),
                cx,
            ))
            .into_any_element(),
            Some(saved) => {
                let rows: Vec<AnyElement> = saved
                    .iter()
                    .map(|(name, config)| self.render_server(name, config, cx))
                    .collect();
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .children(rows)
                    .into_any_element()
            }
        };
        v_flex()
            .w_full()
            .child(h_flex().w_full().justify_end().py_2().child(add))
            .children(error)
            .child(body)
            .children(muted_notices(cx))
    }
}

/// The MCP startup notices the user hid in threads, each with a way to show
/// it again. Nothing while none is hidden.
fn muted_notices(cx: &App) -> Option<AnyElement> {
    let muted = crate::prefs::get(cx).muted_mcp_notices;
    if muted.is_empty() {
        return None;
    }
    let t = text(cx);
    let theme = cx.theme();
    let rows = muted.iter().map(|(server, failure)| {
        let id = format!("{server}-{}", failure.key());
        let show = server.to_owned();
        h_flex()
            .w_full()
            .gap_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(server.to_owned()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(failure_text(failure, t)),
                    ),
            )
            .child(
                look::row_button(
                    SharedString::from(format!("mcp-notice-unmute-{id}")),
                    Lucide::Bell,
                    t.show_notices,
                )
                .flex_none()
                .on_click(move |_, _, cx| {
                    crate::prefs::set_mcp_notice_muted(&show, failure, false, cx)
                }),
            )
            .into_any_element()
    });
    Some(
        v_flex()
            .w_full()
            .pt_6()
            .gap_1()
            .child(div().text_sm().font_medium().child(t.muted_title))
            .child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.muted_help),
            )
            .child(
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(rows),
            )
            .into_any_element(),
    )
}

/// Why the hidden notices said the server failed to start.
fn failure_text(failure: McpStartupFailure, t: &text::Text) -> &'static str {
    match failure {
        McpStartupFailure::SignIn => t.failure_sign_in,
        McpStartupFailure::MissingDesktopApp => t.failure_desktop_app,
        McpStartupFailure::MissingProgram => t.failure_program,
        McpStartupFailure::Other | McpStartupFailure::Unknown => t.failure_other,
    }
}

/// The active server's MCP servers, once it sent its settings.
fn servers(cx: &App) -> Option<&BTreeMap<String, McpServerConfig>> {
    cx.try_global::<ServerSettingsShown>()?
        .0
        .as_ref()
        .map(|settings| &settings.mcp_servers)
}

/// Sends `patch` to the active server. `None` when there is none to send to.
fn send(
    patch: BTreeMap<String, Option<McpServerConfig>>,
    cx: &App,
) -> Option<oneshot::Receiver<Result<ServerSettings, RpcError>>> {
    let (_, backend) = source_control_backend(cx)?;
    let input = UpdateSettingsInput::patch(SettingsPatch {
        mcp_servers: Some(patch),
        ..SettingsPatch::default()
    });
    Some(backend.call(UPDATE_SETTINGS, input))
}

/// What a save came to, with why it failed in the server's words: the cause
/// of its `ServerSettingsError`, else its message.
fn outcome(
    answer: Result<Result<ServerSettings, RpcError>, oneshot::error::RecvError>,
) -> Result<(), String> {
    match answer {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(RpcError::Failed(error))) => Err(error["cause"]
            .as_str()
            .or_else(|| error["message"].as_str())
            .map_or_else(|| error.to_string(), str::to_owned)),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(RpcError::Interrupted.to_string()),
    }
}
