//! What puts the dialog away, and what keeps it with the title being typed.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    AppContext as _, Empty, Modifiers, SharedString, TestAppContext, VisualTestContext, point, px,
    size,
};

use super::Words;

/// The titles the dialog passed on.
type Saved = Rc<RefCell<Vec<String>>>;

/// Opens the dialog over an empty title. Only "Work" is a title it takes.
fn open(closes_outside: bool, cx: &mut TestAppContext) -> (Saved, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(1000.), px(800.)));
    let saved = Saved::default();
    let titles = saved.clone();
    cx.update(|window, cx| {
        let words = Words {
            heading: "Add profile",
            help: Some("Enter a name"),
            save: "Save",
            cancel: "Cancel",
            placeholder: SharedString::default(),
        };
        let title = SharedString::default();
        super::open(
            words,
            title,
            closes_outside,
            window,
            cx,
            move |title, _, _| {
                titles.borrow_mut().push(title.to_owned());
                title == "Work"
            },
        );
    });
    cx.run_until_parked();
    (saved, cx)
}

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(|window, cx| window.has_active_dialog(cx))
}

#[gpui_kit::test]
fn a_refused_title_stays_to_be_corrected(cx: &mut TestAppContext) {
    let (saved, cx) = open(true, cx);
    cx.simulate_input("Wor");
    cx.simulate_keystrokes("enter");
    assert!(is_open(cx));
    cx.simulate_input("k");
    cx.simulate_keystrokes("enter");
    assert!(!is_open(cx));
    assert_eq!(*saved.borrow(), ["Wor", "Work"]);
}

#[gpui_kit::test]
fn a_press_beside_the_dialog_closes_only_one_that_allows_it(cx: &mut TestAppContext) {
    for closes_outside in [true, false] {
        let (saved, cx) = open(closes_outside, cx);
        cx.simulate_click(point(px(20.), px(700.)), Modifiers::none());
        assert_eq!(is_open(cx), !closes_outside);
        assert!(saved.borrow().is_empty());
    }
}
