//! Pairing with a server from the connect form, and removing one.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_connections::form::Step;
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, pairing, saved};
use tern_l10n::Locale;

use crate::host::Host;
use crate::local::render_local;
use crate::prefs;
use crate::text::{self, t};

/// The fields of the connect form. What else there is to it is a
/// [`Form`](tern_connections::form::Form).
pub struct Fields {
    server: Entity<InputState>,
    code: Entity<InputState>,
}

impl Fields {
    pub fn new(locale: Locale, window: &mut Window, cx: &mut App) -> Self {
        let strings = text::text(locale);
        let server =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.server_placeholder));
        let code = cx.new(|cx| InputState::new(window, cx).placeholder(strings.code_placeholder));
        Self { server, code }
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
    if !this.connect_form().can_pair() {
        return;
    }
    let server = this.connect_fields().server.read(cx).value();
    let code = this.connect_fields().code.read(cx).value();
    let target = match pairing::parse(&server, &code) {
        Ok(target) => target,
        Err(error) => {
            this.step_form(Step::Say(Some((t(cx).pairing_error)(&error))), cx);
            return;
        }
    };
    // tern runs this Mac's server itself; a server on this Mac is not one
    // to pair with.
    if local_server::is_loopback(&target.http_origin) {
        this.step_form(Step::Say(Some(t(cx).local_pair_refused.into())), cx);
        return;
    }
    this.step_form(Step::Pairing(true), cx);
    this.step_form(Step::Say(None), cx);
    let paired = cx.background_executor().spawn(async move {
        pairing::pair(&target, "tern").map(|endpoint| {
            let saved = saved::add(&endpoint);
            (endpoint, saved)
        })
    });
    cx.spawn_in(window, async move |this, cx| {
        let result = paired.await;
        let _ = this.update_in(cx, |this, window, cx| {
            this.step_form(Step::Pairing(false), cx);
            match result {
                Ok((endpoint, saved)) => {
                    if let Err(error) = saved {
                        let error = (t(cx).connected_but_unsaved)(&error.to_string());
                        this.show_notice(error.into(), cx);
                    }
                    // A pairing started in the dialog ends it.
                    leave_dialog(this, window, cx);
                    this.step_form(Step::Say(None), cx);
                    let fields = this.connect_fields();
                    for input in [&fields.server, &fields.code] {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.connect(endpoint, cx);
                }
                Err(error) => this.step_form(Step::Say(Some((t(cx).pairing_error)(&error))), cx),
            }
            cx.notify();
        });
    })
    .detach();
}

/// Closes the dialog that adds a server, if the form is in it.
pub(crate) fn leave_dialog<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    if !this.connect_form().is_in_dialog() {
        return;
    }
    this.step_form(Step::InDialog(false), cx);
    if window.has_active_dialog(cx) {
        window.close_dialog(cx);
    }
}

/// Opens the connect form in a dialog to pair with one more server.
/// With no server yet, the form already fills the window.
pub fn add_server<H: Host>(this: &mut H, window: &mut Window, cx: &mut Context<H>) {
    this.step_form(Step::Say(None), cx);
    if !this.following_any() {
        this.connect_fields()
            .code
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
        return;
    }
    this.step_form(Step::InDialog(true), cx);
    let workspace = cx.weak_entity();
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        let Some(this) = workspace.upgrade() else {
            return dialog;
        };
        if focus.replace(false) {
            this.read(cx)
                .connect_fields()
                .code
                .focus_handle(cx)
                .focus(window, cx);
        }
        let pairing = this.read(cx).connect_form().is_pairing();
        let fields = connect_fields(this.read(cx), this.downgrade(), None, cx);
        let t = t(cx);
        let submit = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| pair(this, window, cx));
        };
        let on_button = submit.clone();
        tern_ui::surfaces::dialog(dialog, t.add_server_heading, fields, cx)
            .w(px(460.))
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
    if !this.connect_form().can_remove() {
        return;
    }
    this.step_form(Step::Removing(true), cx);
    let key = key.clone();
    let removal = {
        let key = key.clone();
        cx.background_executor()
            .spawn(async move { saved::remove(key.origin()) })
    };
    cx.spawn(async move |this, cx| {
        let result = removal.await;
        let _ = this.update(cx, |this, cx| {
            this.step_form(Step::Removing(false), cx);
            match result {
                Ok(()) => {
                    // tern would add this Mac's server again on its next launch.
                    if local_server::is_loopback(key.origin()) {
                        prefs::set_local_dismissed(key.origin(), true, cx);
                    }
                    this.drop_server(&key, cx);
                }
                Err(error) => {
                    this.show_notice((t(cx).session_remove_failed)(&error.to_string()).into(), cx)
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// What the form says about this Mac's server, then its help, fields
/// and error, with what it says of edits that are not saved.
fn connect_fields<H: Host>(
    this: &H,
    workspace: WeakEntity<H>,
    unsaved: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let (theme, t) = (cx.theme(), t(cx));
    let fields = this.connect_fields();
    let error = this.connect_form().error();
    v_flex()
        .gap_3()
        .children(render_local(this, workspace, cx))
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(tern_ui::look::with_code(t.connect_help, cx)),
        )
        .child(Input::new(&fields.code))
        .child(Input::new(&fields.server))
        .when(error.is_some() || unsaved.is_some(), |this| {
            let error = error.map(|error| SharedString::from(error.to_owned()));
            let both = v_flex().text_sm().text_color(theme.danger);
            this.child(
                both.children(error.map(|error| div().child(error)))
                    .children(unsaved),
            )
        })
        .into_any_element()
}

/// The connect form that fills the window while there is no server. It is
/// 420px wide where there is room and narrows with a narrower pane. `unsaved`
/// says which files the last server went without the edits of.
pub fn render_connect<H: Host>(
    this: &H,
    unsaved: Option<AnyElement>,
    cx: &mut Context<H>,
) -> impl IntoElement + use<H> {
    let t = t(cx);
    let pairing = this.connect_form().is_pairing();
    v_flex()
        .w_full()
        .max_w(px(420.))
        .min_w_0()
        .gap_3()
        .child(div().text_lg().child(t.connect_heading))
        .child(connect_fields(this, cx.weak_entity(), unsaved, cx))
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
