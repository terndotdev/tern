use std::time::Duration;

use gpui_kit::component::{Root, Theme};
use gpui_kit::{
    AppContext as _, Background, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    MouseExitEvent, ParentElement as _, Pixels, Point, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, rgb,
};
use tern_ui::copy_feedback::CopyButton;

/// The tooltip's fill, which nothing else in the window has.
const FILL: u32 = 0x7a135e;

/// A message whose copy button shows while the pointer is on it, as the
/// conversation's do.
#[derive(Default)]
struct Message {
    /// Whether something such as the image viewer covers it.
    covered: bool,
}

impl Render for Message {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cover = self.covered.then(|| div().absolute().inset_0().occlude());
        let message = div().size_full().child(
            div().group("message").w(px(300.)).p(px(20.)).child(
                div()
                    .flex()
                    .invisible()
                    .group_hover("message", |style| style.visible())
                    .child(
                        div()
                            .debug_selector(|| "copy".into())
                            .child(CopyButton::new("copy", "Copy", "A message")),
                    ),
            ),
        );
        div().size_full().child(message).children(cover)
    }
}

/// A window with the message in it, and where its copy button is.
fn open(cx: &mut TestAppContext) -> (Entity<Message>, VisualTestContext, Point<Pixels>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::install(cx);
        cx.set_reduce_motion(true);
        Theme::global_mut(cx).tokens.popover = Hsla::from(rgb(FILL)).into();
    });
    let message = cx.new(|_| Message::default());
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| Root::new(message.clone(), window, cx))
        })
        .unwrap()
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let button = cx.debug_bounds("copy").unwrap().center();
    (message, cx, button)
}

/// Whether the next frame has the tooltip. No timer runs before it.
fn shown(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        let fill: Background = rgb(FILL).into();
        window
            .painted_quads()
            .iter()
            .any(|quad| quad.background == fill)
    })
}

/// Lets every timer run out, with the window drawn again on the way.
fn wait(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        shown(cx);
    }
}

#[gpui_kit::test]
fn a_tooltip_goes_as_the_pointer_leaves_its_button(cx: &mut TestAppContext) {
    let (_, mut cx, button) = open(cx);
    cx.simulate_mouse_move(button, None, Default::default());
    assert!(!shown(&mut cx), "it waits for the pointer to rest");
    wait(&mut cx);
    assert!(shown(&mut cx));

    // Beside the button, still on its message.
    cx.simulate_mouse_move(button + point(px(100.), px(0.)), None, Default::default());
    assert!(!shown(&mut cx));
}

#[gpui_kit::test]
fn a_tooltip_stays_away_once_the_pointer_leaves_the_window(cx: &mut TestAppContext) {
    let (_, mut cx, button) = open(cx);
    cx.simulate_mouse_move(button, None, Default::default());
    wait(&mut cx);
    assert!(shown(&mut cx));

    // Straight from the button: the window hears of no move outside it.
    cx.simulate_event(MouseExitEvent {
        position: button,
        ..Default::default()
    });
    assert!(!shown(&mut cx));
    wait(&mut cx);
    assert!(!shown(&mut cx));

    cx.simulate_mouse_move(button, None, Default::default());
    wait(&mut cx);
    assert!(shown(&mut cx));
}

#[gpui_kit::test]
fn a_tooltip_goes_when_the_view_of_its_button_covers_it(cx: &mut TestAppContext) {
    let (message, mut cx, button) = open(cx);
    cx.simulate_mouse_move(button, None, Default::default());
    wait(&mut cx);
    assert!(shown(&mut cx));

    // The pointer stays where it is.
    message.update(&mut cx, |message, cx| {
        message.covered = true;
        cx.notify();
    });
    wait(&mut cx);
    assert!(!shown(&mut cx));
}
