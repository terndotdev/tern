//! A Mermaid diagram of an answer or of a Markdown file in the panel, opened
//! in the image viewer over the whole window.

use gpui_kit::component::TITLE_BAR_HEIGHT;
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use tern_conversation_view::file_panel::FilePanel;
use tern_panel_view::placement::{PanelMode, Surface};
use tern_protocol::ids::ThreadId;
use tern_ui::look::VIEWER_BUTTON;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, answer, here, open_window};

const DIAGRAM: &str = "```mermaid\nflowchart LR\n  A[One] --> B[Two] --> C[Three]\n```\n\n";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

#[track_caller]
fn draw(cx: &mut VisualTestContext) {
    here();
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

/// A window on a thread whose one answer is `text`.
#[track_caller]
fn open_thread(
    text: String,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    // The viewer's own keys, Escape among them.
    cx.update(|_, cx| crate::thread_view::init(cx));
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        answer(this, "a", &[text], cx);
    });
    draw(cx);
    (workspace, cx)
}

fn diagram(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds("diagram").unwrap()
}

/// Whether the viewer was drawn over the window.
#[track_caller]
fn viewer_shows(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.debug_bounds("image-viewer").is_some()
}

#[track_caller]
fn scroll(at: Point<Pixels>, up: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(up))),
        ..Default::default()
    });
    draw(cx);
}

#[test]
fn a_scroll_over_the_viewer_never_moves_the_conversation() {
    run("a_scroll_over_the_viewer_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_scroll_over_the_viewer_in_scratch(cx: &mut TestAppContext) {
    let above = "A paragraph above the diagram.\n\n".repeat(30);
    let under = "A paragraph under the diagram.\n\n".repeat(8);
    let (workspace, cx) = open_thread(format!("{above}{DIAGRAM}{under}"), cx);
    cx.update(|window, cx| {
        let view = workspace.read(cx).stage.conversations.main.clone();
        view.update(cx, |view, cx| view.focus_composer(window, cx));
    });

    // With the pointer over the diagram the conversation scrolls as ever.
    let before = diagram(cx);
    scroll(before.center(), 60., cx);
    let place = diagram(cx);
    assert_eq!(place.top() - before.top(), px(60.));

    // Where a click beside the diagram, which opens nothing, has the keys.
    let beside = point(place.center().x, place.top() - px(6.));
    cx.simulate_click(beside, Modifiers::none());
    assert!(!viewer_shows(cx));
    let focused = cx.update(|window, cx| window.focused(cx));
    assert!(focused.is_some());

    cx.simulate_click(place.center(), Modifiers::none());
    assert!(viewer_shows(cx));
    assert_ne!(cx.update(|window, cx| window.focused(cx)), focused);
    // At the fit, up to the most it zooms and past it, and back.
    for up in [-100., 100.] {
        for _ in 0..12 {
            scroll(place.center(), up, cx);
        }
        // Beside the diagram, on the backdrop, as well.
        scroll(point(px(20.), px(450.)), up, cx);
        assert_eq!(diagram(cx).top(), place.top());
    }
    for _ in 0..14 {
        scroll(place.center(), -100., cx);
    }
    assert_eq!(diagram(cx).top(), place.top());
    cx.simulate_keystrokes("escape");
    assert!(!viewer_shows(cx));
    assert_eq!(diagram(cx).top(), place.top());
    // The keys go back to where they were.
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);

    // As with a click on the backdrop and on the close button, which is in the
    // corner of a box 92% as wide as the window.
    let button = VIEWER_BUTTON / 2.;
    let close = point(
        px(1400. * 0.96 - button),
        TITLE_BAR_HEIGHT + px(24. + button),
    );
    for at in [point(px(20.), px(450.)), close] {
        cx.simulate_click(place.center(), Modifiers::none());
        assert!(viewer_shows(cx));
        cx.simulate_click(at, Modifiers::none());
        assert!(!viewer_shows(cx), "{at:?}");
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
    }
}

#[test]
fn a_diagram_of_a_file_opens_over_the_window_also_from_a_maximized_panel() {
    run("a_diagram_of_a_file_in_scratch");
}

// The viewer is drawn with the conversation, which a maximized panel takes the
// place of.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_diagram_of_a_file_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread("Read the notes.".into(), cx);
    workspace.update(cx, |this, cx| {
        let path = format!("{FOLDER}/notes.md");
        let file = FilePanel::new(path.clone(), None, DIAGRAM.into(), false);
        this.open_file(this.panel().slot(), path, file.show_rendered(true), cx);
    });
    let focus = workspace.read_with(cx, |this, _| this.stage.panels.file_focus.clone());
    for mode in [PanelMode::Expanded, PanelMode::Maximized] {
        cx.update(|_, cx| {
            prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
        });
        assert!(!viewer_shows(cx));
        let place = diagram(cx);
        cx.simulate_click(place.center(), Modifiers::none());
        assert!(viewer_shows(cx), "{mode:?}");
        let viewer = cx.debug_bounds("image-viewer").unwrap();
        assert_eq!(viewer.size, size(px(1400.), px(900.)), "{mode:?}");

        // Its menu too, which goes before it does.
        let middle = point(px(700.), px(450.));
        cx.simulate_mouse_down(middle, MouseButton::Right, Modifiers::none());
        draw(cx);
        cx.simulate_keystrokes("escape");
        assert!(viewer_shows(cx), "{mode:?}");
        cx.simulate_keystrokes("escape");
        assert!(!viewer_shows(cx), "{mode:?}");
        assert!(
            cx.update(|window, cx| focus.contains_focused(window, cx)),
            "{mode:?}"
        );
    }
}
