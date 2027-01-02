//! A Mermaid diagram of an answer or of a Markdown file in the panel, opened
//! in the image viewer over the whole window.

use std::io::Cursor;

use gpui_kit::component::TITLE_BAR_HEIGHT;
use gpui_kit::{
    Bounds, Context, Entity, Focusable as _, Modifiers, MouseButton, Pixels, Point, ScrollDelta,
    ScrollEvent, TestAppContext, VisualTestContext, Window, point, px, size,
};
use serde_json::json;
use tern_backend::Event;
use tern_connections::node::NoNode;
use tern_connections::servers::ServerKey;
use tern_conversation::file_links::FileLink;
use tern_conversation_view::file_panel::FilePanel;
use tern_core::panel::{PanelTab, ToolTab};
use tern_panel_view::placement::{PanelMode, Surface};
use tern_protocol::ids::ThreadId;
use tern_sidebar_view::footer::Page;
use tern_ui::look::VIEWER_BUTTON;

use super::Opening;
use crate::prefs;
use crate::state::{Input, TabChange};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, FOLDER, SERVER, answer, here, open_window};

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

/// A user's message in the thread `a` with the images `one` and `two`, which the server sends.
fn show_sent_images(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let image = |id: &str| {
        json!({
            "type": "image", "id": id, "name": format!("{id}.png"),
            "mimeType": "image/png", "sizeBytes": 1,
        })
    };
    let said = json!({
        "id": "said", "threadId": "a", "ordinal": 0, "status": "completed",
        "type": "user_message", "messageId": "said", "inputIntent": "turn_start",
        "text": "Look", "attachments": [image("one"), image("two")],
    });
    let thread = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "a" },
            "runs": [], "messages": [], "attempts": [], "runtimeRequests": [], "turnItems": [],
            "visibleTurnItems": [{
                "position": 0, "visibility": "local", "sourceThreadId": "a",
                "sourceItemId": "said", "item": said,
            }],
        },
    }))
    .unwrap();
    workspace.update(cx, |this, cx| {
        let server = ServerKey(SERVER.into());
        this.receive(&server, Event::Thread(ThreadId("a".into()), thread), cx);
        for id in ["one", "two"] {
            let mut png = Cursor::new(Vec::new());
            let image = image::RgbaImage::new(64, 64);
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            let came = Event::AttachmentBytes(id.into(), Ok(png.into_inner()));
            this.receive(&server, came, cx);
        }
    });
    draw(cx);
}

fn select(workspace: &Entity<Workspace>, thread: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId(thread.into())), cx);
    });
    draw(cx);
}

/// Whether the viewer shows an image, and not that it is read still.
fn shows_image(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.debug_bounds("image-viewer-frame").is_some()
}

#[test]
fn a_viewer_keeps_the_images_that_it_steps_through_as_the_thread_changes() {
    run("a_viewer_keeps_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_viewer_keeps_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread("Here.".into(), cx);
    show_sent_images(&workspace, cx);
    let held = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            let view = this.stage.conversations.main.read(cx);
            view.sent_image_ids(cx)
        })
    };
    let both = ["one".to_owned(), "two".to_owned()];
    assert_eq!(held(cx), both);
    let first = cx.debug_bounds("sent-image-said-0").unwrap();
    cx.simulate_click(first.center(), Modifiers::none());
    assert!(viewer_shows(cx) && shows_image(cx));

    select(&workspace, "b", cx);
    assert!(viewer_shows(cx));
    assert_eq!(held(cx), both);
    cx.simulate_keystrokes("right");
    assert!(shows_image(cx), "the other one is there too");
    cx.simulate_keystrokes("escape");
    assert!(!viewer_shows(cx));
    // They go with the next thread that is left.
    select(&workspace, "a", cx);
    assert_eq!(held(cx), Vec::<String>::new());
}

/// Opens the viewer at an image file, as a link in the conversation does.
fn open_file(this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let path = std::env::current_dir().unwrap().join("linked.png");
    image::RgbaImage::new(64, 64).save(&path).unwrap();
    let path = path.display().to_string();
    let owner = this.state.panel_owner().clone();
    let file = FileLink { path, line: None };
    this.open_as(Opening::ViewerHere, file, None, owner, window, cx);
}

fn open_menu(cx: &mut VisualTestContext) {
    let middle = point(px(700.), px(450.));
    cx.simulate_mouse_down(middle, MouseButton::Right, Modifiers::none());
    draw(cx);
}

#[test]
fn the_keys_go_back_to_where_they_were_as_the_viewer_closes() {
    run("the_keys_go_back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_keys_go_back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread("Here.".into(), cx);
    let view = workspace.read_with(cx, |this, _| this.stage.conversations.main.clone());
    let composer = view.read_with(cx, |view, cx| view.field(cx).focus_handle(cx));
    let chrome = workspace.read_with(cx, |this, _| this.stage.chrome.focus_handle.clone());
    // The composer has them where nothing had.
    for (from, to) in [
        (Some(&composer), &composer),
        (Some(&chrome), &chrome),
        (None, &composer),
    ] {
        cx.update(|window, cx| {
            match from {
                Some(from) => from.focus(window, cx),
                None => window.blur(cx),
            }
            workspace.update(cx, |this, cx| open_file(this, window, cx));
        });
        assert!(viewer_shows(cx));
        assert!(!cx.update(|window, _| to.is_focused(window)));
        // The menu of the image gives them back to the viewer.
        open_menu(cx);
        cx.simulate_keystrokes("escape");
        assert!(viewer_shows(cx));
        cx.simulate_keystrokes("escape");
        assert!(!viewer_shows(cx));
        assert!(cx.update(|window, _| to.is_focused(window)), "{from:?}");
    }
}

#[test]
fn a_viewer_shows_where_the_conversation_does_that_opened_it() {
    run("a_viewer_shows_where_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_viewer_shows_where_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_thread("Here.".into(), cx);
    let lock = |reason: Option<NoNode>, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| this.take(Input::Locked(reason), cx));
        draw(cx);
    };

    // That of the thread.
    cx.update(|window, cx| workspace.update(cx, |this, cx| open_file(this, window, cx)));
    assert!(viewer_shows(cx));
    type Turn = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
    let pages: [(&str, Turn, Turn); 2] = [
        (
            "settings",
            |this, window, cx| this.open_page(Page::Settings, window, cx),
            |this, window, cx| this.close_settings(window, cx),
        ),
        (
            "archive",
            Workspace::toggle_archive,
            Workspace::toggle_archive,
        ),
    ];
    for (name, opens, closes) in pages {
        cx.update(|window, cx| workspace.update(cx, |this, cx| opens(this, window, cx)));
        assert!(!viewer_shows(cx), "{name}");
        cx.update(|window, cx| workspace.update(cx, |this, cx| closes(this, window, cx)));
        assert!(viewer_shows(cx), "{name}");
    }
    lock(Some(NoNode::NotFound), cx);
    assert!(!viewer_shows(cx));
    lock(None, cx);
    assert!(viewer_shows(cx));
    workspace.update(cx, |this, cx| this.select(None, cx));
    assert!(!viewer_shows(cx), "no conversation shows");
    select(&workspace, "a", cx);
    assert!(viewer_shows(cx));
    let backdrop = point(px(20.), px(450.));
    cx.simulate_click(backdrop, Modifiers::none());
    assert!(!viewer_shows(cx));

    // That of the conversation beside it, which a tab shows.
    let child = ThreadId("b".into());
    workspace.update(cx, |this, cx| {
        this.open_subagent_tab(child.clone(), cx);
        answer(this, "b", &[DIAGRAM.into()], cx);
    });
    draw(cx);
    let place = diagram(cx);
    cx.simulate_click(place.center(), Modifiers::none());
    assert!(viewer_shows(cx));
    let changes = TabChange::Open(PanelTab::Tool(ToolTab::Changes));
    workspace.update(cx, |this, cx| this.change_tabs_here(changes, cx));
    assert!(!viewer_shows(cx));
    workspace.update(cx, |this, cx| this.open_subagent_tab(child, cx));
    assert!(viewer_shows(cx));
    // Each conversation has its own.
    cx.update(|window, cx| workspace.update(cx, |this, cx| open_file(this, window, cx)));
    for left in [true, false] {
        draw(cx);
        cx.simulate_click(backdrop, Modifiers::none());
        assert_eq!(viewer_shows(cx), left);
    }
}
