use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Context, IntoElement, ParentElement as _, Render, Role, Styled as _, TestAppContext, Window,
    div, px,
};
use tern_updater::Version;

use super::callout;
use crate::updater::Offer;

/// The callout as wide as the narrowest sidebar lets it get, and how often it
/// was closed.
struct Card {
    offer: Offer,
    dismissed: Rc<Cell<usize>>,
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dismissed = self.dismissed.clone();
        div()
            .w(px(250.))
            .child(callout(self.offer, cx, move |_, _| {
                dismissed.set(dismissed.get() + 1)
            }))
    }
}

#[gpui_kit::test]
fn the_callout_has_no_button_but_the_one_that_closes_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for downloaded in [false, true] {
        let dismissed = Rc::new(Cell::new(0));
        let card = Card {
            offer: Offer {
                version: Version::parse("1.20261226.0").unwrap(),
                downloaded,
            },
            dismissed: dismissed.clone(),
        };
        let (_, cx) = cx.add_window_view(|_, _| card);
        let (buttons, close) = cx.update(|window, _| {
            let buttons = window.find_all_by_role(Role::Button).len();
            (buttons, window.find("updater-callout-dismiss").bounds())
        });
        assert_eq!(buttons, 1);
        cx.simulate_click(close.center(), Default::default());
        assert_eq!(dismissed.get(), 1);
    }
}
