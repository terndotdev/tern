use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Root, h_flex};
use gpui_kit::{
    AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, Window, div, point, px,
};
use serde_json::json;
use tern_l10n::Locale::{English, Korean};
use tern_protocol::shell::ModelSelection;

use super::{header_actions, hover_effort};

#[test]
fn hover_effort_uses_composer_labels_and_keeps_unlisted_values() {
    let catalog = serde_json::from_value::<Vec<_>>(json!([{
        "id": "effort", "label": "Reasoning effort", "type": "select",
        "current_value": "high", "options": [{"id": "high", "label": "High"}],
    }]))
    .unwrap();
    let explicit = ModelSelection(json!({"options": [{"id": "effort", "value": "high"}]}));
    assert_eq!(
        hover_effort(&explicit, &catalog, English).as_deref(),
        Some("High")
    );
    assert_eq!(
        hover_effort(&explicit, &catalog, Korean).as_deref(),
        Some("높음")
    );

    let absent = ModelSelection(json!({"options": {"fastMode": true}}));
    assert_eq!(hover_effort(&absent, &catalog, English), None);
    assert_eq!(hover_effort(&absent, &catalog, Korean), None);

    let unlisted = ModelSelection(json!({"options": {"effort": "future-level"}}));
    for locale in [English, Korean] {
        assert_eq!(
            hover_effort(&unlisted, &catalog, locale).as_deref(),
            Some("future-level")
        );
        assert_eq!(
            hover_effort(&unlisted, &[], locale).as_deref(),
            Some("future-level")
        );
    }
}

#[derive(Default)]
struct Clicks {
    header: Cell<usize>,
    new_thread: Cell<usize>,
    menu: Cell<usize>,
}

struct Header(Rc<Clicks>);

impl Render for Header {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let header = self.0.clone();
        let new_thread = self.0.clone();
        let menu = self.0.clone();
        h_flex()
            .id("header")
            .child(div().w(px(80.)).child("Project"))
            .child(
                header_actions()
                    .child(
                        div().debug_selector(|| "new-thread".into()).child(
                            Button::new("new-thread").ghost().label("+").on_click(
                                move |_, _, _| {
                                    new_thread.new_thread.set(new_thread.new_thread.get() + 1)
                                },
                            ),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "menu".into()).child(
                            Button::new("menu").ghost().label("…").dropdown_menu(
                                move |popup, _, _| {
                                    menu.menu.set(menu.menu.get() + 1);
                                    popup.item(PopupMenuItem::new("Action"))
                                },
                            ),
                        ),
                    ),
            )
            .on_click(move |_, _, _| header.header.set(header.header.get() + 1))
    }
}

#[gpui_kit::test]
fn sidebar_header_actions_do_not_activate_the_header(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let clicks = Rc::new(Clicks::default());
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let header = cx.new(|_| Header(clicks.clone()));
        Root::new(header, window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.simulate_click(point(px(20.), px(10.)), Default::default());
    assert_eq!(clicks.header.get(), 1);

    let new_thread = cx.debug_bounds("new-thread").unwrap().center();
    cx.simulate_click(new_thread, Default::default());
    assert_eq!(clicks.new_thread.get(), 1);
    assert_eq!(clicks.header.get(), 1);

    let menu = cx.debug_bounds("menu").unwrap().center();
    cx.simulate_click(menu, Default::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(clicks.menu.get(), 1);
    assert_eq!(clicks.header.get(), 1);
}

#[test]
fn the_footer_trades_its_icons_for_back_on_the_pages() {
    use super::{FooterRow, Shown, footer_row};
    assert_eq!(footer_row(Shown::Thread), Some(FooterRow::Icons));
    assert_eq!(footer_row(Shown::Archive), Some(FooterRow::Back));
    assert_eq!(footer_row(Shown::PullRequests), Some(FooterRow::Back));
    assert_eq!(footer_row(Shown::Issues), Some(FooterRow::Back));
    // Settings draws its own sidebar, with its own way back.
    assert_eq!(footer_row(Shown::Settings), None);
}
