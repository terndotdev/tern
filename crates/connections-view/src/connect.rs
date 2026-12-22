//! Pairing with a server from the connect form, and removing one.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, pairing, saved};
use tern_l10n::Locale;

use crate::host::Host;
use crate::local::render_local;
use crate::prefs;
use crate::text::{self, t};

/// The connect form's fields and what pairing from it is doing.
pub struct ConnectForm {
    pub server: Entity<InputState>,
    pub code: Entity<InputState>,
    /// What went wrong, as the form says it.
    pub error: Option<SharedString>,
    /// Whether a pairing from the form is under way.
    pub pairing: bool,
    /// Whether the local server's entry is being saved.
    pub(crate) saving_local: bool,
    /// Whether a saved connection is being removed.
    removing: bool,
    /// Whether the form is open in the dialog that adds a server.
    pub adding_server: bool,
}

impl ConnectForm {
    pub fn new(locale: Locale, window: &mut Window, cx: &mut App) -> Self {
        let strings = text::text(locale);
        let server =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.server_placeholder));
        let code = cx.new(|cx| InputState::new(window, cx).placeholder(strings.code_placeholder));
        Self {
            server,
            code,
            error: None,
            pairing: false,
            saving_local: false,
            removing: false,
            adding_server: false,
        }
    }

    /// Writes the fields' placeholders in `locale`.
    pub fn relocalize(&self, locale: Locale, window: &mut Window, cx: &mut App) {
        let strings = text::text(locale);
        for (input, placeholder) in [
            (&self.server, strings.server_placeholder),
            (&self.code, strings.code_placeholder),
        ] {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }
}

/// Pairs with the server the connect form names, saves it, and connects.
pub fn pair<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    if this.connect_form().pairing || this.connect_form().removing {
        return;
    }
    let server = this.connect_form().server.read(cx).value();
    let code = this.connect_form().code.read(cx).value();
    let target = match pairing::parse(&server, &code) {
        Ok(target) => target,
        Err(error) => {
            this.connect_form_mut().error = Some((t(cx).pairing_error)(&error).into());
            cx.notify();
            return;
        }
    };
    // tern runs this Mac's server itself; a server on this Mac is not one
    // to pair with.
    if local_server::is_loopback(&target.http_origin) {
        this.connect_form_mut().error = Some(t(cx).local_pair_refused.into());
        cx.notify();
        return;
    }
    this.connect_form_mut().pairing = true;
    this.connect_form_mut().error = None;
    cx.notify();
    let paired = cx.background_executor().spawn(async move {
        pairing::pair(&target, "tern").map(|endpoint| {
            let saved = saved::add(&endpoint);
            (endpoint, saved)
        })
    });
    cx.spawn_in(window, async move |this, cx| {
        let result = paired.await;
        let _ = this.update_in(cx, |this, window, cx| {
            this.connect_form_mut().pairing = false;
            match result {
                Ok((endpoint, saved)) => {
                    if let Err(error) = saved {
                        let error = (t(cx).connected_but_unsaved)(&error.to_string());
                        this.show_notice(error.into());
                    }
                    // A pairing started in the dialog ends it.
                    if std::mem::take(&mut this.connect_form_mut().adding_server)
                        && window.has_active_dialog(cx)
                    {
                        window.close_dialog(cx);
                    }
                    this.connect_form_mut().error = None;
                    let form = this.connect_form();
                    for input in [&form.server, &form.code] {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.connect(endpoint, cx);
                }
                Err(error) => {
                    this.connect_form_mut().error = Some((t(cx).pairing_error)(&error).into())
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Opens the connect form in a dialog to pair with one more server.
/// With no server yet, the form already fills the window.
pub fn add_server<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    this.connect_form_mut().error = None;
    if !this.following_any() {
        this.connect_form().code.focus_handle(cx).focus(window, cx);
        cx.notify();
        return;
    }
    this.connect_form_mut().adding_server = true;
    let workspace = cx.weak_entity();
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        let Some(this) = workspace.upgrade() else {
            return dialog;
        };
        if focus.replace(false) {
            this.read(cx)
                .connect_form()
                .code
                .focus_handle(cx)
                .focus(window, cx);
        }
        let pairing = this.read(cx).connect_form().pairing;
        let fields = connect_fields(this.read(cx), this.downgrade(), cx);
        let t = t(cx);
        let submit = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| pair(this, window, cx));
        };
        let on_button = submit.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .w(px(460.))
            .title(t.add_server_heading)
            .child(fields)
            .on_ok(move |_, window, cx| {
                submit(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("pair")
                            .primary()
                            .label(if pairing { t.connecting } else { t.connect })
                            .disabled(pairing)
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
    });
    cx.notify();
}

/// Asks before tern forgets the server named `name`, and calls `remove` when
/// the user says so. [`remove_server`] forgets it.
pub fn ask_remove_server(
    name: SharedString,
    window: &mut Window,
    cx: &mut App,
    remove: impl Fn(&mut App) + 'static,
) {
    let remove = Rc::new(remove);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (remove, t) = (remove.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.remove_server_title)
            .description((t.remove_server_body)(&name))
            .ok_text(t.remove)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                remove(cx);
                true
            })
    });
}

/// Forgets the server at `key`, its token with it, and stops following
/// it.
pub fn remove_server<H: Host>(this: &mut H, key: &ServerKey, cx: &mut Context<H>) {
    let form = this.connect_form_mut();
    if form.removing || form.pairing || form.saving_local {
        return;
    }
    form.removing = true;
    let key = key.clone();
    let removal = {
        let key = key.clone();
        cx.background_executor()
            .spawn(async move { saved::remove(key.origin()) })
    };
    cx.spawn(async move |this, cx| {
        let result = removal.await;
        let _ = this.update(cx, |this, cx| {
            this.connect_form_mut().removing = false;
            match result {
                Ok(()) => {
                    // tern would add this Mac's server again on its next launch.
                    if local_server::is_loopback(key.origin()) {
                        prefs::set_local_dismissed(key.origin(), true, cx);
                    }
                    this.drop_server(&key, cx);
                }
                Err(error) => {
                    this.show_notice((t(cx).session_remove_failed)(&error.to_string()).into())
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// What the form says about this Mac's server, then its help, fields
/// and error.
fn connect_fields<H: Host>(this: &H, workspace: WeakEntity<H>, cx: &App) -> AnyElement {
    let (theme, t) = (cx.theme(), t(cx));
    let form = this.connect_form();
    v_flex()
        .gap_3()
        .children(render_local(this, workspace, cx))
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(tern_ui::look::with_code(t.connect_help, cx)),
        )
        .child(Input::new(&form.code))
        .child(Input::new(&form.server))
        .when_some(form.error.clone(), |this, error| {
            this.child(div().text_sm().text_color(theme.danger).child(error))
        })
        .into_any_element()
}

/// The connect form that fills the window while there is no server. It is
/// 420px wide where there is room and narrows with a narrower pane.
pub fn render_connect<H: Host>(this: &H, cx: &mut Context<H>) -> impl IntoElement + use<H> {
    let t = t(cx);
    let pairing = this.connect_form().pairing;
    v_flex()
        .w_full()
        .max_w(px(420.))
        .min_w_0()
        .gap_3()
        .child(div().text_lg().child(t.connect_heading))
        .child(connect_fields(this, cx.weak_entity(), cx))
        .child(
            h_flex().justify_end().child(
                Button::new("pair")
                    .primary()
                    .label(if pairing { t.connecting } else { t.connect })
                    .disabled(pairing)
                    .on_click(cx.listener(|this, _, window, cx| pair(this, window, cx))),
            ),
        )
}
