//! Which number holds, and what is saved when.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{AnyInputState, Paste};
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, EntityInputHandler as _, IntoElement,
    Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
    div, point, px, size,
};

use super::{NumberSetting, PAUSE, all_saved, save_all, width};
use crate::look;

/// How long the page takes to save a number.
const SAVES_IN: Duration = Duration::from_secs(1);

struct Page {
    value: Option<u32>,
    /// Why it saves nothing.
    refuses: Option<&'static str>,
    asked: Vec<Option<u32>>,
    shows: bool,
    /// Whether it counts days and can be turned off.
    days: bool,
    step: u32,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity();
        div()
            .size_full()
            .children(self.shows.then(|| NumberSetting {
                id: "number".into(),
                label: "Number",
                help: "A number from 1 to 20.",
                value: self.value,
                range: 1..=20,
                default: 2,
                step: self.step,
                unit: self.days.then_some(["day", "days"]),
                can_be_off: self.days,
                save: Rc::new(move |number, cx| {
                    page.update(cx, |page, _| page.asked.push(number));
                    let page = page.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(SAVES_IN).await;
                        page.update(cx, |page, cx| {
                            if let Some(reason) = page.refuses {
                                return Err(reason.into());
                            }
                            page.value = number;
                            cx.notify();
                            Ok(())
                        })
                    })
                }),
            }))
    }
}

fn page(value: u32, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let made = Rc::new(RefCell::new(None));
    let (_, cx) = cx.add_window_view({
        let made = made.clone();
        move |window, cx| {
            let page = cx.new(|_| Page {
                value: Some(value),
                refuses: None,
                asked: Vec::new(),
                shows: true,
                days: false,
                step: 1,
            });
            *made.borrow_mut() = Some(page.clone());
            Root::new(page, window, cx)
        }
    });
    let page = made.take().unwrap();
    cx.simulate_resize(size(px(600.), px(400.)));
    // Only the active window tells that a field lost the focus.
    cx.update(|window, _| window.activate_window());
    draw(cx);
    (page, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Presses the field, at the right end of the row.
fn press(cx: &mut VisualTestContext) {
    let field = point(px(580.), px(look::SETTING_ROW_HEIGHT / 2.));
    cx.simulate_click(field, Modifiers::none());
    draw(cx);
}

fn clear(cx: &mut VisualTestContext) {
    press(cx);
    cx.simulate_keystrokes("right right right backspace backspace backspace");
    assert_eq!(shown(cx), "");
}

/// Puts `text` in place of what the field has, without entering it.
fn write(text: &str, cx: &mut VisualTestContext) {
    clear(cx);
    cx.simulate_input(text);
    draw(cx);
}

/// Pastes `text`, from the test's own clipboard.
fn paste(text: &str, cx: &mut VisualTestContext) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.dispatch_action(Paste);
    draw(cx);
}

/// What the field shows.
fn shown(cx: &mut VisualTestContext) -> String {
    draw(cx);
    cx.update(|window, cx| {
        let Some(AnyInputState::Input(field)) = window.focused_input(cx) else {
            panic!("the field has the focus");
        };
        field.read(cx).value().to_string()
    })
}

fn saved(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(SAVES_IN);
    draw(cx);
}

/// Stays at the number stepped to, until it is on its way.
fn paused(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(PAUSE);
    draw(cx);
}

/// The numbers it was asked to save.
fn asked(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<u32> {
    let asked = page.read_with(cx, |page, _| page.asked.clone());
    asked.into_iter().flatten().collect()
}

fn value(page: &Entity<Page>, cx: &mut VisualTestContext) -> Option<u32> {
    page.read_with(cx, |page, _| page.value)
}

/// Presses the row `x` from its left end.
fn press_at(x: f32, cx: &mut VisualTestContext) {
    let at = point(px(x), px(look::SETTING_ROW_HEIGHT / 2.));
    cx.simulate_click(at, Modifiers::none());
    draw(cx);
}

#[gpui_kit::test]
fn a_typed_number_holds_once_entered_and_stays_in_the_range(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    for (typed, holds) in [("7", 7), ("35", 20), ("0", 1), ("12", 12)] {
        write(typed, cx);
        let before = asked(&page, cx).len();
        assert_eq!(shown(cx), typed);
        cx.simulate_keystrokes("enter");
        assert_eq!(shown(cx), holds.to_string());
        assert_eq!(asked(&page, cx)[before..], [holds], "{typed}");
        saved(cx);
        assert_eq!(shown(cx), holds.to_string());
    }
    // The number that holds is not saved again, and nothing is no number.
    for typed in ["12", ""] {
        write(typed, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(shown(cx), "12");
    }
    assert_eq!(asked(&page, cx), [7, 20, 1, 12]);
    // Leaving the field enters the number too.
    write("5", cx);
    cx.update(|window, cx| window.blur(cx));
    draw(cx);
    assert_eq!(asked(&page, cx).last(), Some(&5));
}

#[gpui_kit::test]
fn nothing_but_digits_gets_into_the_field_typed_or_pasted(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    for refused in [
        "a", "ㅎ", "한", "-", "+", ".", ",", " ", "\t", "e", "%", "٣", "½",
    ] {
        write("1", cx);
        cx.simulate_input(refused);
        assert_eq!(shown(cx), "1", "{refused:?} typed");
        paste(refused, cx);
        assert_eq!(shown(cx), "1", "{refused:?} pasted");
    }
    // Digits do not come in with something else, nor is the number put together from them.
    for refused in [
        "-5", "1.5", "1e3", "1,000", " 7", "7 ", "7개", "0x10", "3\t4", "3\n4", "3\r\n4", "\t7",
    ] {
        clear(cx);
        paste(refused, cx);
        assert_eq!(shown(cx), "", "{refused:?} pasted");
    }
    cx.simulate_keystrokes("enter");
    assert_eq!(shown(cx), "2");
    assert_eq!(asked(&page, cx), [0; 0]);

    // A copied line ends in a break.
    for (pasted, holds) in [("12", 12), ("15\r\n", 15)] {
        clear(cx);
        paste(pasted, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(asked(&page, cx).last(), Some(&holds));
        saved(cx);
    }
}

#[gpui_kit::test]
fn a_syllable_an_input_method_composes_leaves_the_number(cx: &mut TestAppContext) {
    let (page, cx) = page(7, cx);
    press(cx);
    cx.update(|window, cx| {
        let Some(AnyInputState::Input(field)) = window.focused_input(cx) else {
            panic!("the field has the focus");
        };
        field.update(cx, |field, cx| {
            field.replace_and_mark_text_in_range(None, "ㅎ", None, window, cx);
            field.replace_and_mark_text_in_range(None, "하", None, window, cx);
            field.replace_text_in_range(None, "한", window, cx);
            field.unmark_text(window, cx);
        });
    });
    assert_eq!(shown(cx), "7");
    cx.simulate_keystrokes("enter");
    assert_eq!(shown(cx), "7");
    assert_eq!(asked(&page, cx), [0; 0]);
}

#[gpui_kit::test]
fn a_number_of_any_length_is_read_as_one(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    let long = "9".repeat(400);
    for (typed, holds) in [
        ("007", 7),
        // One more than a u32 holds, and one that would come round to 3.
        ("4294967296", 20),
        ("000", 1),
        ("4294967299", 20),
        ("00000000000000000005", 5),
        (long.as_str(), 20),
    ] {
        clear(cx);
        paste(typed, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(shown(cx), holds.to_string());
        saved(cx);
        assert_eq!(asked(&page, cx).last(), Some(&holds), "{typed}");
    }
    // The number that holds, written longer, is no change.
    let before = asked(&page, cx).len();
    write("020", cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(shown(cx), "20");
    assert_eq!(asked(&page, cx).len(), before);
    // Nor does stepping from a number too long for a u32 go wrong.
    clear(cx);
    paste(&long, cx);
    cx.simulate_keystrokes("up");
    assert_eq!(shown(cx), "20");
    cx.simulate_keystrokes("down enter");
    assert_eq!(asked(&page, cx).last(), Some(&19));
}

/// Lowering how long a thread may rest settled those of every day on the way,
/// when each step was saved.
#[gpui_kit::test]
fn only_the_number_the_user_stops_at_is_saved(cx: &mut TestAppContext) {
    let (page, cx) = page(7, cx);
    press(cx);
    for left in (1..7).rev() {
        cx.simulate_keystrokes("down");
        assert_eq!(shown(cx), left.to_string());
        cx.executor().advance_clock(PAUSE / 2);
        draw(cx);
        assert_eq!(asked(&page, cx), [0; 0], "{left}");
    }
    // Past the end of the range there is nothing to step to.
    cx.simulate_keystrokes("down");
    assert_eq!(shown(cx), "1");
    paused(cx);
    assert_eq!(asked(&page, cx), [1]);
    saved(cx);
    assert_eq!(value(&page, cx), Some(1));
    // There and back is no change.
    cx.simulate_keystrokes("up down");
    paused(cx);
    assert_eq!(asked(&page, cx), [1]);
}

#[gpui_kit::test]
fn enter_and_leaving_the_field_save_a_step_at_once(cx: &mut TestAppContext) {
    let (page, cx) = page(7, cx);
    press(cx);
    cx.simulate_keystrokes("up up enter");
    draw(cx);
    assert_eq!(asked(&page, cx), [9]);
    saved(cx);
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| window.blur(cx));
    draw(cx);
    assert_eq!(asked(&page, cx), [9, 10]);
    saved(cx);
    paused(cx);
    assert_eq!(asked(&page, cx), [9, 10]);
}

#[gpui_kit::test]
fn numbers_are_saved_one_at_a_time_and_only_the_last_of_those_meanwhile(cx: &mut TestAppContext) {
    let (page, cx) = page(18, cx);
    press(cx);
    cx.simulate_keystrokes("up enter");
    assert_eq!(shown(cx), "19");
    cx.simulate_keystrokes("down enter down enter");
    assert_eq!(shown(cx), "17");
    assert_eq!(asked(&page, cx), [19]);
    saved(cx);
    // The page has 19 by now, which the field has gone on from.
    assert_eq!(value(&page, cx), Some(19));
    assert_eq!(shown(cx), "17");
    assert_eq!(asked(&page, cx), [19, 17]);
    saved(cx);
    assert_eq!(value(&page, cx), Some(17));
    assert_eq!(shown(cx), "17");
}

#[gpui_kit::test]
fn a_number_that_is_not_saved_gives_way_to_the_one_that_holds(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    page.update(cx, |page, _| page.refuses = Some("The disk is full."));
    press(cx);
    cx.simulate_keystrokes("up enter");
    assert_eq!(shown(cx), "3");
    saved(cx);
    assert_eq!(shown(cx), "2");
    let says = |cx: &mut VisualTestContext| cx.debug_bounds("number-not-saved").is_some();
    assert!(says(cx));
    page.update(cx, |page, _| page.refuses = None);
    cx.simulate_keystrokes("up enter");
    draw(cx);
    assert!(!says(cx));
    saved(cx);
    assert_eq!(shown(cx), "3");
    assert!(!says(cx));
}

#[gpui_kit::test]
fn what_changes_elsewhere_shows_and_esc_puts_back_what_holds(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    press(cx);
    let change = |value, cx: &mut VisualTestContext| {
        page.update(cx, |page, cx| {
            page.value = Some(value);
            cx.notify();
        })
    };
    change(9, cx);
    assert_eq!(shown(cx), "9");
    write("14", cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(cx), "9");
    assert_eq!(asked(&page, cx), [0; 0]);
    // It does not take the number from under the user, who is on the way to another.
    cx.simulate_keystrokes("up");
    change(4, cx);
    assert_eq!(shown(cx), "10");
    paused(cx);
    assert_eq!(asked(&page, cx), [10]);
}

#[gpui_kit::test]
fn a_row_that_goes_away_saves_the_number_it_has(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    let show = |shows, cx: &mut VisualTestContext| {
        page.update(cx, |page, cx| {
            page.shows = shows;
            cx.notify();
        });
        draw(cx);
    };
    // Stepped to and not saved yet, and while another is on its way.
    for (keys, holds) in [("up up", 4), ("up enter up", 6)] {
        press(cx);
        cx.simulate_keystrokes(keys);
        show(false, cx);
        saved(cx);
        saved(cx);
        assert_eq!(value(&page, cx), Some(holds), "{keys}");
        show(true, cx);
    }
    // Typed, and out of the range.
    write("35", cx);
    show(false, cx);
    saved(cx);
    assert_eq!(value(&page, cx), Some(20));
    // With nothing new there is nothing to save.
    let before = asked(&page, cx).len();
    show(true, cx);
    show(false, cx);
    assert_eq!(asked(&page, cx).len(), before);
}

#[gpui_kit::test]
fn tern_can_wait_for_the_last_number_before_it_ends(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    assert!(cx.update(|_, cx| save_all(cx)));
    press(cx);
    cx.simulate_keystrokes("up up");
    assert!(!cx.update(|_, cx| save_all(cx)));
    assert_eq!(asked(&page, cx), [4]);
    assert!(!cx.update(|_, cx| all_saved(cx)));
    saved(cx);
    assert!(cx.update(|_, cx| all_saved(cx)));
    assert_eq!(value(&page, cx), Some(4));
}

#[gpui_kit::test]
fn turned_off_it_keeps_its_number_for_when_it_is_on_again(cx: &mut TestAppContext) {
    let (page, cx) = page(7, cx);
    page.update(cx, |page, cx| {
        page.days = true;
        cx.notify();
    });
    draw(cx);
    let switch = |cx: &mut VisualTestContext| {
        press_at(590., cx);
        saved(cx);
    };
    switch(cx);
    assert_eq!(value(&page, cx), None);
    switch(cx);
    assert_eq!(value(&page, cx), Some(7));
    // Turned off elsewhere, it has the number from before too.
    page.update(cx, |page, cx| {
        page.value = None;
        cx.notify();
    });
    draw(cx);
    switch(cx);
    assert_eq!(value(&page, cx), Some(7));
}

#[gpui_kit::test]
fn a_number_first_seen_off_is_the_default_once_it_is_on(cx: &mut TestAppContext) {
    let (page, cx) = page(7, cx);
    page.update(cx, |page, cx| {
        (page.days, page.shows) = (true, false);
        page.value = None;
        cx.notify();
    });
    draw(cx);
    page.update(cx, |page, cx| {
        page.shows = true;
        cx.notify();
    });
    draw(cx);
    press_at(590., cx);
    saved(cx);
    assert_eq!(value(&page, cx), Some(2));
}

/// Beside the field the button took room from the help, which then needed another line and moved
/// the field down.
#[gpui_kit::test]
fn another_number_than_the_default_has_a_button_back_to_it_that_moves_nothing(
    cx: &mut TestAppContext,
) {
    let (page, cx) = page(2, cx);
    // As narrow as makes the help fill its line.
    for width in 200..260 {
        cx.simulate_resize(size(px(width as f32), px(400.)));
        draw(cx);
        let field = cx.debug_bounds("number-field");
        assert!(field.is_some());
        assert_eq!(cx.debug_bounds("number-reset"), None);
        let change = |value, cx: &mut VisualTestContext| {
            page.update(cx, |page, cx| {
                page.value = Some(value);
                cx.notify();
            });
            draw(cx);
        };
        change(7, cx);
        assert!(cx.debug_bounds("number-reset").is_some());
        assert_eq!(cx.debug_bounds("number-field"), field, "{width}");
        change(2, cx);
    }
    page.update(cx, |page, cx| {
        page.value = Some(7);
        cx.notify();
    });
    draw(cx);
    let button = cx.debug_bounds("number-reset").unwrap().center();
    cx.simulate_click(button, Modifiers::none());
    draw(cx);
    saved(cx);
    assert_eq!(asked(&page, cx), [2]);
    // At the default there is none.
    assert_eq!(cx.debug_bounds("number-reset"), None);
}

#[gpui_kit::test]
fn a_step_is_as_large_as_the_row_says_and_ends_at_the_range(cx: &mut TestAppContext) {
    let (page, cx) = page(2, cx);
    page.update(cx, |page, _| {
        page.step = 8;
        page.shows = false;
    });
    page.update(cx, |_, cx| cx.notify());
    draw(cx);
    page.update(cx, |page, cx| {
        page.shows = true;
        cx.notify();
    });
    draw(cx);
    press(cx);
    for holds in ["10", "18", "20"] {
        cx.simulate_keystrokes("up");
        assert_eq!(shown(cx), holds);
    }
    cx.simulate_keystrokes("down");
    assert_eq!(shown(cx), "12");
}

#[test]
fn the_field_is_as_wide_for_one_digit_as_for_three_and_wider_from_four_on() {
    for most in [0, 9, 20, 99, 240, 999] {
        assert_eq!(width(most, px(16.)), px(47.), "{most}");
    }
    let wider = [1_000, 50_000].map(|most| width(most, px(16.)));
    assert_eq!(wider, [px(56.), px(65.)]);
    // The digits keep their room in the smallest and in the largest text.
    for (rem, digits) in [(12., 20.25), (20., 33.75)] {
        assert_eq!(width(240, px(rem)) - px(20.), px(digits));
    }
}
