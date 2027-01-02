//! The MCP servers the active server adds to every agent session
//! (`serverSettings.mcpServers`): listed, added, edited, switched and deleted,
//! each with where its sign-in is when an agent asked for one, and the
//! startup notices the user hid in threads. The settings page shows it and
//! puts its functions in a [`Host`].

mod form;
mod text;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::mcp::{Asked, MutedNotices, NoticeState};
use tern_core::RpcError;
use tern_protocol::mcp::{McpServerConfig, McpTransport};
use tern_protocol::server::ServerSettings;
use tern_protocol::thread::McpStartupFailure;
use tern_ui::look::{self, Lucide, Spinner};
use tokio::sync::oneshot;

pub use text::{Text, text};

/// What a change to the MCP servers answers: the server's settings after it,
/// or why it failed. The sender dropped means the connection went away.
pub type Answer = oneshot::Receiver<Result<ServerSettings, RpcError>>;

/// What the section reads from the app and asks of it: the active server's
/// MCP servers and the change that saves them, the sign-ins agents asked
/// for, and the startup notices the user hid.
pub trait Host {
    /// The active server's MCP servers, once it sent its settings.
    fn servers(&self, cx: &App) -> Option<BTreeMap<String, McpServerConfig>>;
    /// Whether the active server is connected, so it can take a change.
    fn connected(&self, cx: &App) -> bool;
    /// What names the active server, as [`Self::send`] takes it.
    fn server(&self, cx: &App) -> Option<String>;
    /// Sends `patch` of `serverSettings.mcpServers` to `server`, whichever server is
    /// on screen by then. `None` when tern is not connected to it.
    fn send(
        &self,
        server: &str,
        patch: BTreeMap<String, Option<McpServerConfig>>,
        cx: &App,
    ) -> Option<Answer>;
    /// The latest notice on the active server's threads that asked `server`
    /// to sign in, and where its sign-in is.
    fn sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)>;
    /// Opens the sign-in `request` asked for.
    fn sign_in(&self, request: Asked, window: &mut Window, cx: &mut App);
    /// The MCP startup notices the user hid in threads.
    fn muted_notices(&self, cx: &App) -> MutedNotices;
    /// Shows `server`'s startup notices of `failure` in threads again.
    fn show_notices(&self, server: &str, failure: McpStartupFailure, cx: &mut App);
    /// Draws the section again whenever the settings, the sign-ins or the
    /// hidden notices change.
    fn observe(&self, cx: &mut Context<McpServersView>) -> Vec<Subscription>;
}

/// The MCP servers section, which the settings page shows.
pub struct McpServersView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    /// Servers with a change on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why the last change failed.
    error: Option<SharedString>,
    _observe: Vec<Subscription>,
}

impl McpServersView {
    pub fn new(app: Rc<dyn Host>, cx: &mut Context<Self>) -> Self {
        let observe = app.observe(cx);
        Self {
            app,
            busy: HashSet::new(),
            error: None,
            _observe: observe,
        }
    }

    /// Opens the form for a new server, or to edit the one saved as `name`.
    fn open_form(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.app.servers(cx).unwrap_or_default();
        let app = self.app.clone();
        let form = cx.new(|cx| form::McpServerForm::new(app, name, saved, window, cx));
        form::open(form, window, cx);
    }

    /// Sends `patch` for `name` to `server`, and shows why it failed if it does.
    fn change(
        &mut self,
        server: &str,
        name: String,
        patch: BTreeMap<String, Option<McpServerConfig>>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.app.send(server, patch, cx) else {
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

    fn switch(
        &mut self,
        server: &str,
        name: &str,
        config: &McpServerConfig,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        // The patch replaces the server whole. Its saved secrets go back
        // redacted, as they came, which keeps them.
        let config = McpServerConfig {
            enabled: on,
            ..config.clone()
        };
        let patch = BTreeMap::from([(name.to_owned(), Some(config))]);
        self.change(server, name.to_owned(), patch, cx);
    }

    fn confirm_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        let Some(server) = self.app.server(cx) else {
            return;
        };
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (server, view, t) = (server.clone(), view.clone(), text(cx));
            let name = name.clone();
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
                    let _ = view.update(cx, |view, cx| view.change(&server, name, patch, cx));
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
        let request = self.app.sign_in_request(name, cx);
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
        let app = self.app.clone();
        let menu_name = name.to_owned();
        let server = self.app.server(cx);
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
                // The menu stays open as another server comes on screen.
                let [edit_on, delete_on] = [server.clone(), server.clone()];
                let (again, app) = (again.clone(), app.clone());
                menu.item(
                    PopupMenuItem::new(t.edit)
                        .icon(Lucide::Pencil)
                        .disabled(!editable)
                        .on_click(move |_, window, cx| {
                            let name = edit_name.clone();
                            let _ = edit_view.update(cx, |view, cx| {
                                if view.app.server(cx) == edit_on {
                                    view.open_form(Some(name), window, cx);
                                }
                            });
                        }),
                )
                .when(signed_in, |menu| {
                    menu.item(
                        PopupMenuItem::new(t.sign_in_again)
                            .icon(Lucide::KeyRound)
                            .on_click(move |_, window, cx| {
                                if let Some(request) = again.clone() {
                                    app.sign_in(request, window, cx);
                                }
                            }),
                    )
                })
                .separator()
                .item(PopupMenuItem::new(t.delete).icon(Lucide::Trash).on_click(
                    move |_, window, cx| {
                        let name = delete_name.clone();
                        let _ = delete_view.update(cx, |view, cx| {
                            if view.app.server(cx) == delete_on {
                                view.confirm_delete(&name, window, cx);
                            }
                        });
                    },
                ))
            });
        let (switch_on, switch_name) = (self.app.server(cx), name.to_owned());
        let switch_config = config.clone();
        let switch = Switch::new(SharedString::from(format!("mcp-server-enabled-{name}")))
            .checked(config.enabled)
            .disabled(busy || !editable)
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                if let Some(server) = &switch_on {
                    this.switch(server, &switch_name, &switch_config, *on, cx);
                }
            }));
        let (sign_in_line, sign_in_action) = request
            .map(|(asked, state)| sign_in_status(&self.app, name, asked, state, cx))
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

fn sign_in_status(
    app: &Rc<dyn Host>,
    name: &str,
    asked: Asked,
    state: NoticeState,
    cx: &App,
) -> SignInStatus {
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
        let app = app.clone();
        look::row_button(
            SharedString::from(format!("mcp-server-sign-in-{name}")),
            Lucide::KeyRound,
            label,
        )
        .on_click(move |_, window, cx| app.sign_in(asked.clone(), window, cx))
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
        let saved = self.app.servers(cx);
        let connected = saved.is_some() && self.app.connected(cx);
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
            .child(look::section_heading(t.title, t.help, Some(add), cx).pb_2())
            .children(error)
            .child(body)
            .children(muted_notices(&self.app, cx))
    }
}

/// The MCP startup notices the user hid in threads, each with a way to show
/// it again. Nothing while none is hidden.
fn muted_notices(app: &Rc<dyn Host>, cx: &App) -> Option<AnyElement> {
    let muted = app.muted_notices(cx);
    if muted.is_empty() {
        return None;
    }
    let t = text(cx);
    let theme = cx.theme();
    let rows = muted.iter().map(|(server, failure)| {
        let id = format!("{server}-{}", failure.key());
        let (show, app) = (server.to_owned(), app.clone());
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
                .on_click(move |_, _, cx| app.show_notices(&show, failure, cx)),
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
