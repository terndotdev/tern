//! The question the model picker asks before a thread moves to another Google
//! account or Codex home, which [`tern_providers::account_switch`] decides.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use tern_providers::models::ModelChoice;

use crate::text::t;

/// Asks to move the thread to `choice`'s account, and runs `on_ok` when the
/// user agrees.
pub fn confirm(
    choice: &ModelChoice,
    on_ok: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let on_ok: Rc<dyn Fn(&mut App)> = Rc::new(on_ok);
    let codex = choice.driver.as_deref() == Some("codex");
    let name = choice.provider.clone();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let on_ok = on_ok.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title(if codex {
                text.account_switch.codex_title
            } else {
                text.account_switch.google_title
            })
            .description((text.account_switch.body)(&name))
            .ok_text(text.account_switch.switch)
            .cancel_text(text.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                on_ok(cx);
                true
            })
    });
}
