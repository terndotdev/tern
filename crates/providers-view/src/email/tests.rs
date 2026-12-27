use gpui_kit::{
    Bounds, Context, IntoElement, Modifiers, MouseExitEvent, ParentElement as _, Pixels, Render,
    ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};

const MASKED: &str = "masked-email";
const WHOLE: &str = "whole-email";

/// The line the sign-in ends with, in `width`.
struct Line {
    email: &'static str,
    width: Pixels,
}

impl Render for Line {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = format!("Added {} to your accounts.", self.email);
        div()
            .w(self.width)
            .child(super::text_with(&text, Some(self.email)))
    }
}

fn line<'a>(
    email: &'static str,
    width: Pixels,
    cx: &'a mut TestAppContext,
) -> &'a mut VisualTestContext {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Line { email, width });
    cx.run_until_parked();
    cx
}

/// Where the email is, none when it shows in the other form.
fn at(form: &'static str, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(form)
}

fn move_to(position: gpui_kit::Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
}

#[gpui_kit::test]
fn an_email_in_a_sentence_is_whole_only_under_the_cursor(cx: &mut TestAppContext) {
    let cx = line("someone@example.com", px(600.), cx);
    let masked = at(MASKED, cx).unwrap();
    assert_eq!(at(WHOLE, cx), None);

    move_to(masked.center(), cx);
    let whole = at(WHOLE, cx).unwrap();
    assert_eq!(at(MASKED, cx), None);
    // The words after it move over.
    assert_eq!(whole.origin, masked.origin);
    assert!(whole.size.width > masked.size.width);

    // The cursor over the words around it is not over the email.
    move_to(whole.origin - point(px(5.), px(-5.)), cx);
    assert_eq!(at(MASKED, cx), Some(masked));

    for left in [true, false] {
        move_to(masked.center(), cx);
        assert!(at(WHOLE, cx).is_some());
        if left {
            cx.simulate_event(MouseExitEvent::default());
        } else {
            cx.simulate_event(ScrollEvent {
                position: masked.center(),
                ..Default::default()
            });
        }
        assert_eq!(at(MASKED, cx), Some(masked));
    }
}

#[gpui_kit::test]
fn an_email_that_moves_from_under_the_cursor_stays_whole(cx: &mut TestAppContext) {
    // Room for the masked email on the first line, not for the whole one.
    let cx = line("someone@example.com", px(225.), cx);
    let masked = at(MASKED, cx).unwrap();
    move_to(masked.center(), cx);
    let whole = at(WHOLE, cx).unwrap();
    assert!(whole.top() >= masked.bottom(), "{whole:?} {masked:?}");

    move_to(masked.center() + point(px(3.), px(0.)), cx);
    assert_eq!(at(WHOLE, cx), Some(whole));
    move_to(whole.center(), cx);
    assert_eq!(at(WHOLE, cx), Some(whole));
    move_to(whole.bottom_right() + point(px(20.), px(20.)), cx);
    assert_eq!(at(MASKED, cx), Some(masked));
}

#[gpui_kit::test]
fn an_email_shorter_than_its_mask_stays_whole_to_the_masks_end(cx: &mut TestAppContext) {
    let cx = line("a@b.co", px(600.), cx);
    let masked = at(MASKED, cx).unwrap();
    let end = point(masked.right() - px(1.), masked.center().y);
    move_to(end, cx);
    let whole = at(WHOLE, cx).unwrap();
    assert!(whole.right() < end.x, "{whole:?} {masked:?}");
    move_to(end - point(px(0.), px(1.)), cx);
    assert_eq!(at(WHOLE, cx), Some(whole));
}
