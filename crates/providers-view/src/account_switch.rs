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

#[cfg(test)]
mod tests {
    use super::{Rc, confirm};
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{AppContext as _, Empty, TestAppContext, px, size};
    use std::cell::RefCell;
    use tern_providers::{models, testing};

    #[gpui_kit::test]
    fn google_dialog_changes_selection_only_when_confirmed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        cx.simulate_resize(size(px(800.), px(600.)));
        let models = models::choices(&testing::google_account_config());
        let home = &models[0];
        let work = &models[1];
        let selected = Rc::new(RefCell::new(home.selection()));
        for key in ["escape", "enter"] {
            let on_ok = selected.clone();
            let selection = work.selection();
            cx.update(|window, cx| {
                confirm(
                    work,
                    move |_| *on_ok.borrow_mut() = selection.clone(),
                    window,
                    cx,
                );
            });
            cx.run_until_parked();
            assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
            assert_eq!(*selected.borrow(), home.selection());
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(
                *selected.borrow(),
                if key == "enter" {
                    work.selection()
                } else {
                    home.selection()
                },
            );
        }
    }
}
