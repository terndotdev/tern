//! What a press, a drag and a scroll in the conversation select, over an
//! answer's image and its text.

use gpui_kit::base::TextSelection;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Background, Bounds, Context, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta,
    ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, point, px, size,
};
use serde_json::json;
use tern_backend::Event;
use tern_connections::servers::ServerKey;
use tern_protocol::ids::ThreadId;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

/// A folder for the answer's image, in the test's own.
fn folder() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap()
}

/// A window on a thread whose answer has an image, read from `folder`, with
/// paragraphs above and under it, more than the window shows.
fn open_answer<'a>(
    folder: &tempfile::TempDir,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let picture = folder.path().join("picture.png");
    image::RgbaImage::new(320, 200).save(&picture).unwrap();
    let above = "A paragraph above the picture.\n\n".repeat(30);
    let under = "A paragraph under the picture.\n\n".repeat(6);
    // Markdown takes a backslash before a dot as an escape.
    let path = picture.display().to_string().replace('\\', "/");
    let text = format!("{above}![The picture](<{path}>)\n\n{under}");
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    // The viewer's own keys, Escape among them.
    cx.update(|_, cx| crate::thread_view::init(cx));
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        answer(this, "a", &[text], cx);
    });
    for _ in 0..3 {
        draw(cx);
    }
    (workspace, cx)
}

/// Has the server send the thread `id`, with an answer for each of `texts`.
fn answer(this: &mut Workspace, id: &str, texts: &[String], cx: &mut Context<Workspace>) {
    let items: Vec<_> = texts
        .iter()
        .enumerate()
        .map(|(position, text)| {
            let answer = format!("{id}-answer-{position}");
            json!({
                "position": position, "visibility": "local",
                "sourceThreadId": id, "sourceItemId": answer,
                "item": {
                    "id": answer, "threadId": id, "ordinal": position,
                    "status": "completed", "type": "assistant_message",
                    "messageId": answer, "text": text
                }
            })
        })
        .collect();
    let snapshot = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": id },
            "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": items
        }
    }))
    .unwrap();
    let thread = Event::Thread(ThreadId(id.into()), snapshot);
    this.receive(&ServerKey(SERVER.into()), thread, cx);
}

/// Where the answer's image shows.
fn picture(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds("thumbnail-picture").unwrap()
}

/// What is selected, as a copy takes it.
fn selected(cx: &mut VisualTestContext) -> String {
    draw(cx);
    cx.update(TextSelection::selected_text)
}

/// Whether the image's row is painted as selected.
fn highlighted(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    let picture = picture(cx);
    cx.update(|window, cx| {
        let fill: Background = cx.theme().selection.into();
        let scale = window.scale_factor();
        window.painted_quads().iter().any(|quad| {
            quad.background == fill && quad.bounds.contains(&picture.center().scale(scale))
        })
    })
}

/// Two fingers that move the conversation by `distance` under a still
/// pointer.
fn scroll(at: Point<Pixels>, distance: Pixels, cx: &mut VisualTestContext) {
    for (touch_phase, distance) in [
        (TouchPhase::Started, px(0.)),
        (TouchPhase::Moved, distance / 2.),
        (TouchPhase::Moved, distance / 2.),
        (TouchPhase::Ended, px(0.)),
    ] {
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), distance)),
            touch_phase,
            ..Default::default()
        });
        draw(cx);
    }
}

#[test]
fn a_scroll_after_a_click_on_an_image_selects_nothing() {
    run("a_scroll_after_a_click_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_scroll_after_a_click_in_scratch(cx: &mut TestAppContext) {
    let folder = folder();
    let (_workspace, cx) = open_answer(&folder, cx);
    let before = picture(cx);
    let at = before.center();

    // Without a press, a scroll selects nothing.
    scroll(at, px(60.), cx);
    assert_eq!(picture(cx).top() - before.top(), px(60.));
    assert_eq!(selected(cx), "");

    let at = picture(cx).center();
    cx.simulate_click(at, Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("image-viewer").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("image-viewer").is_none());

    scroll(at, px(240.), cx);
    assert_eq!(selected(cx), "");
    assert!(!highlighted(cx));
}

#[test]
fn a_drag_over_an_image_selects_it() {
    run("a_drag_over_an_image_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_over_an_image_in_scratch(cx: &mut TestAppContext) {
    let folder = folder();
    let (_workspace, cx) = open_answer(&folder, cx);
    let picture = picture(cx);
    let above = point(picture.left() + px(1.), picture.top() - px(24.));
    let left = Some(MouseButton::Left);
    let none = Modifiers::default();

    // From the text above, and from the image itself.
    for (from, to) in [(above, picture.center()), (picture.center(), above)] {
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.simulate_mouse_move(from + (to - from) / 2., left, none);
        cx.simulate_mouse_move(to, left, none);
        assert!(highlighted(cx));
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        let text = selected(cx);
        assert!(text.contains("The picture"), "{text:?}");
        assert!(highlighted(cx));
        assert!(cx.debug_bounds("image-viewer").is_none());

        // It stays as it was made while the conversation scrolls.
        scroll(to, px(60.), cx);
        scroll(to, px(-60.), cx);
        assert_eq!(selected(cx), text);
        cx.simulate_mouse_move(to, None, none);
        assert_eq!(selected(cx), text);
    }
}
