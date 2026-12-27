//! What a press, a drag and a scroll select: over an answer's image and its
//! text, and in panes side by side.

use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui_kit::base::TextSelection;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::Copy;
use gpui_kit::component::text::TextView;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, Background, Bounds, ClipboardItem, Context, Entity, InteractiveElement as _, Modifiers,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, ScrollDelta, ScrollEvent,
    Styled as _, TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px, size,
};
use serde_json::json;
use tern_backend::{Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_conversation_view::file_panel::FilePanel;
use tern_listings::opening::OpenOn;
use tern_listings_view::host::Host;
use tern_panel_view::placement::{Dock, PanelMode, Surface};
use tern_protocol::ids::ThreadId;

use super::TextPane;
use crate::prefs;
use crate::workspace::listings::ListingKind;
use crate::workspace::test_support::{self, FOLDER, SERVER, open_window};
use crate::workspace::{Links, Workspace, install_listings};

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

/// Where the line `Chat line 07.` of an answer or `File line 07.` of the file
/// shows in its pane.
#[derive(Clone, Copy, Debug)]
struct Row {
    number: u32,
    y: Pixels,
}

/// Lines that say whose they are and which.
fn lines(whose: &str, numbers: RangeInclusive<u32>) -> String {
    numbers
        .map(|number| format!("{whose} line {number:02} is one of many.\n\n"))
        .collect()
}

/// The numbers of the whole lines of `whose` in `text`.
fn numbers(whose: &str, text: &str) -> Vec<u32> {
    text.split(&format!("{whose} line "))
        .skip(1)
        .filter_map(|rest| rest.get(..2)?.parse().ok())
        .collect()
}

/// A window on a thread with three answers, and a Markdown file shown as it
/// reads in the panel docked at `dock`.
fn open_panes(dock: Dock, cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        let answers = [1..=20, 21..=40, 41..=60].map(|numbers| lines("Chat", numbers));
        answer(this, "a", &answers, cx);
        let path = format!("{FOLDER}/notes.md");
        let file = FilePanel::new(path.clone(), None, lines("File", 1..=60), false);
        this.open_file(path, file.show_rendered(true), cx);
        prefs::update_panels(|panels| panels.move_to(Surface::Tools, dock), cx);
    });
    for _ in 0..3 {
        draw(cx);
    }
    (workspace, cx)
}

/// Where the conversation and the panel docked at `dock` show.
fn panes(
    workspace: &Entity<Workspace>,
    dock: Dock,
    cx: &mut VisualTestContext,
) -> [Bounds<Pixels>; 2] {
    workspace.update(cx, |this, cx| {
        let chat = this.thread_panel_area.get();
        let (right, _) = this.docks.tools_right_and_width().unwrap();
        let file = match dock {
            Dock::Right => Bounds::from_corners(chat.top_right(), point(right, chat.bottom())),
            Dock::Bottom => {
                Bounds::from_corners(chat.bottom_left(), point(chat.right(), px(1000.)))
            }
        };
        // A maximized panel has the conversation's place too.
        match prefs::get(cx).panels.tools.mode {
            PanelMode::Maximized => [chat, chat.union(&file)],
            _ => [chat, file],
        }
    })
}

fn press(at: Point<Pixels>, click_count: usize, modifiers: Modifiers, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count,
        first_mouse: false,
    });
}

/// What a drag through `points` selects at each of them but the first.
fn drag(points: &[Point<Pixels>], cx: &mut VisualTestContext) -> Vec<String> {
    let none = Modifiers::default();
    press(points[0], 1, none, cx);
    let texts = points[1..]
        .iter()
        .map(|point| {
            cx.simulate_mouse_move(*point, Some(MouseButton::Left), none);
            selected(cx)
        })
        .collect();
    cx.simulate_mouse_up(*points.last().unwrap(), MouseButton::Left, none);
    texts
}

/// Within the text of `pane`, whose column is in its middle.
fn text_x(pane: Bounds<Pixels>) -> Pixels {
    (pane.center().x - px(300.)).max(pane.left() + px(100.))
}

/// The lines of `whose` around the middle of `pane`, found with three clicks,
/// which select a line.
fn rows(whose: &str, pane: Bounds<Pixels>, cx: &mut VisualTestContext) -> Vec<Row> {
    let none = Modifiers::default();
    let x = text_x(pane);
    let mut rows: Vec<Row> = Vec::new();
    for step in 0..12 {
        let y = pane.center().y - px(100.) + px(16.) * step as f32;
        press(point(x, y), 3, none, cx);
        cx.simulate_mouse_up(point(x, y), MouseButton::Left, none);
        let text = selected(cx);
        if let [number] = numbers(whose, &text)[..]
            && rows.last().is_none_or(|row| row.number != number)
        {
            rows.push(Row { number, y });
        }
    }
    cx.update(TextSelection::clear);
    rows
}

/// The text copied with the shortcut.
fn copied(cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("Nothing copied.".into()));
        window.dispatch_action(Box::new(Copy), cx);
    });
    cx.run_until_parked();
    let item = cx.update(|_, cx| cx.read_from_clipboard());
    item.and_then(|item| item.text()).unwrap()
}

/// Checks that `text` has whole lines of `whose` and nobody else's, and
/// returns their numbers.
fn only(whose: &str, text: &str) -> Vec<u32> {
    for other in ["Chat", "File", "Dialog"] {
        assert!(other == whose || !text.contains(other), "{text}");
    }
    let numbers = numbers(whose, text);
    assert!(!numbers.is_empty(), "{text:?}");
    numbers
}

/// A drag from a line in the middle of a pane's text to a line under it, on to
/// the pane's margin and then over the other pane, both ways.
fn drags_out(workspace: &Entity<Workspace>, dock: Dock, cx: &mut VisualTestContext) {
    let [chat, file] = panes(workspace, dock, cx);
    for (whose, pane, other) in [("File", file, chat), ("Chat", chat, file)] {
        let rows = rows(whose, pane, cx);
        let (from, to) = (rows[0], rows[3]);
        let x = text_x(pane);
        let margin = match other.center().x < pane.center().x {
            true => pane.left() + px(4.),
            false => pane.right() - px(4.),
        };
        let beside = match dock {
            Dock::Right => point(other.center().x, to.y),
            // Above or under, over the text there.
            Dock::Bottom => point(text_x(other), other.center().y),
        };
        let through = [
            point(x, from.y),
            point(x, to.y),
            point(margin, to.y),
            beside,
        ];
        let texts = drag(&through, cx);
        let between = [from.number + 1, from.number + 2];
        assert!(only(whose, &texts[0]).starts_with(&between));
        assert!(only(whose, &texts[1]).starts_with(&between));
        only(whose, &texts[2]);
        if dock == Dock::Right {
            // The rest of the way is past the end or the start of the line.
            assert_eq!(texts[1], texts[2]);
        }
        // It stays once the button is up, and a copy takes it.
        assert_eq!(selected(cx), texts[2]);
        assert_eq!(copied(cx), texts[2].trim());
    }
}

#[test]
fn a_drag_out_of_a_pane_selects_only_there() {
    run("a_drag_out_beside_in_scratch");
    run("a_drag_out_under_in_scratch");
    run("a_drag_out_of_a_conversation_beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_out_beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    drags_out(&workspace, Dock::Right, cx);
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_out_under_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Bottom, cx);
    drags_out(&workspace, Dock::Bottom, cx);
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_out_of_a_conversation_beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    // A subagent's conversation in the file's place.
    workspace.update(cx, |this, cx| {
        this.open_subagent_tab(ThreadId("one".into()), cx);
        answer(this, "one", &[lines("File", 1..=60)], cx);
    });
    for _ in 0..3 {
        draw(cx);
    }
    drags_out(&workspace, Dock::Right, cx);
}

#[test]
fn a_drag_from_a_pane_s_margin_selects_only_there() {
    run("a_drag_from_a_margin_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_from_a_margin_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [chat, file] = panes(&workspace, Dock::Right, cx);
    // On the left, since a scrollbar that always shows, as on Windows, takes
    // the press on the right.
    let chat_margin = chat.left() + px(4.);
    let file_margin = file.left() + px(4.);
    for (whose, pane, margin) in [("File", file, file_margin), ("Chat", chat, chat_margin)] {
        let rows = rows(whose, pane, cx);
        let (from, to) = (rows[0], rows[3]);
        let texts = drag(&[point(margin, from.y), point(text_x(pane), to.y)], cx);
        let whole = only(whose, &texts[0]);
        assert!(whole.contains(&(from.number + 1)) && whole.contains(&(to.number - 1)));
    }
}

#[test]
fn a_press_in_another_pane_starts_anew() {
    run("a_press_in_another_pane_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_press_in_another_pane_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [chat, file] = panes(&workspace, Dock::Right, cx);
    let (none, shift) = (Modifiers::default(), Modifiers::shift());
    let sides = [("File", file), ("Chat", chat)].map(|(whose, pane)| {
        let at = rows(whose, pane, cx);
        let at = at.into_iter().map(|row| point(text_x(pane), row.y));
        (whose, at.collect::<Vec<_>>())
    });
    for [(whose, from), (other, to)] in [sides.clone(), [sides[1].clone(), sides[0].clone()]] {
        // A click takes away what is selected in the other pane.
        drag(&[from[0], from[3]], cx);
        only(whose, &selected(cx));
        cx.simulate_click(to[0], none);
        assert_eq!(selected(cx), "");

        // So does a drag, which selects only where it is.
        drag(&[from[0], from[3]], cx);
        only(other, &drag(&[to[0], to[3]], cx)[0]);

        // Shift extends from the last click in the pane, not from a word
        // picked in the other.
        press(from[0], 2, none, cx);
        cx.simulate_mouse_up(from[0], MouseButton::Left, none);
        assert_ne!(selected(cx), "");
        cx.simulate_click(to[0], shift);
        assert_eq!(selected(cx), "");
        cx.simulate_click(to[3], shift);
        only(other, &selected(cx));

        // Two clicks select a word there at once.
        drag(&[from[0], from[3]], cx);
        press(to[0], 2, none, cx);
        cx.simulate_mouse_up(to[0], MouseButton::Left, none);
        let word = selected(cx);
        assert!(!word.is_empty() && !word.contains(' '), "{word:?}");
    }
}

#[test]
fn a_pane_that_goes_leaves_the_other_to_select_in() {
    run("a_pane_that_goes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_pane_that_goes_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let none = Modifiers::default();
    // Holds the button after a drag down the middle of a pane.
    let hold = |whose: &str, cx: &mut VisualTestContext| {
        draw(cx);
        let [chat, file] = panes(&workspace, Dock::Right, cx);
        let pane = if whose == "File" { file } else { chat };
        let from = point(text_x(pane), pane.center().y - px(100.));
        let to = from + point(px(0.), px(160.));
        press(from, 1, none, cx);
        cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
        only(whose, &selected(cx));
        to
    };
    let let_go = |at: Point<Pixels>, cx: &mut VisualTestContext| {
        assert_eq!(selected(cx), "");
        let further = at + point(px(0.), px(20.));
        cx.simulate_mouse_move(further, Some(MouseButton::Left), none);
        cx.simulate_mouse_up(further, MouseButton::Left, none);
        assert_eq!(selected(cx), "");
    };
    let put_away = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.panel.tabs.toggle_collapsed();
            cx.notify();
        });
    };
    let set_mode = |mode, cx: &mut VisualTestContext| {
        workspace.update(cx, |_, cx| {
            prefs::update_panels(|panels| panels.set_mode(Surface::Tools, mode), cx);
            cx.notify();
        });
    };

    // The panel is put away in the middle of a drag there.
    let at = hold("File", cx);
    put_away(cx);
    let_go(at, cx);
    let at = hold("Chat", cx);
    cx.simulate_mouse_up(at, MouseButton::Left, none);

    // The panel takes the conversation's place in the middle of one there.
    put_away(cx);
    let at = hold("Chat", cx);
    set_mode(PanelMode::Maximized, cx);
    let_go(at, cx);
    let at = hold("File", cx);
    cx.simulate_mouse_up(at, MouseButton::Left, none);
    set_mode(PanelMode::Expanded, cx);

    // Another thread shows in the middle of one.
    let at = hold("Chat", cx);
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("b".into())), cx);
        answer(this, "b", &[lines("Chat", 1..=60)], cx);
    });
    let_go(at, cx);
    let at = hold("Chat", cx);
    cx.simulate_mouse_up(at, MouseButton::Left, none);
}

/// Where three clicks select a line that has `text`, looked for from the
/// bottom of `pane` up.
fn find(text: &str, pane: Bounds<Pixels>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let none = Modifiers::default();
    let mut at = pane.bottom_left() + point(px(60.), px(-8.));
    while pane.contains(&at) {
        press(at, 3, none, cx);
        cx.simulate_mouse_up(at, MouseButton::Left, none);
        if selected(cx).contains(text) {
            return at;
        }
        at.y -= px(16.);
    }
    panic!("{text:?} does not show");
}

#[test]
fn a_page_and_what_is_beside_it_select_apart() {
    run("a_page_beside_the_panel_in_scratch");
    run("a_page_beside_its_inspector_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_page_beside_the_panel_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [page, file] = panes(&workspace, Dock::Right, cx);
    let none = Modifiers::default();
    cx.update(|window, cx| {
        cx.set_global(Links(workspace.downgrade()));
        install_listings(cx);
        cx.global_mut::<Host>().fake = true;
        prefs::set_listings_open_on(OpenOn::AllProjects, cx);
        workspace.update(cx, |this, cx| {
            this.open_listing(ListingKind::Issues, window, cx);
            this.listing_panel_open = true;
        });
    });
    draw(cx);
    // An issue opens in the right half of the page.
    let opened = (50..400).step_by(25).any(|y| {
        cx.simulate_click(page.origin + point(px(200.), px(y as f32)), none);
        draw(cx);
        let start = cx.update(|window, _| window.try_find("issue-detail-start"));
        start.is_some()
    });
    assert!(opened);
    let issue = Bounds::from_corners(point(page.center().x, page.top()), page.bottom_right());
    let body = find("Upstream has workspace-wide", issue, cx);
    let comment = find("The server half", issue, cx);

    let beside = point(file.center().x, comment.y);
    for text in drag(&[body, comment, beside], cx) {
        assert!(text.contains("Add both pages"), "{text:?}");
        assert!(!text.contains("File"), "{text}");
    }
    let rows = rows("File", file, cx);
    let from = point(text_x(file), rows[0].y);
    let margin = point(file.left() + px(4.), rows[3].y);
    let beside = point(body.x, rows[3].y);
    for text in drag(&[from, margin, beside], cx) {
        assert!(only("File", &text).contains(&(rows[0].number + 1)));
        assert!(!text.contains("Add both pages"), "{text}");
    }
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_page_beside_its_inspector_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let server = ServerKey(SERVER.into());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            test_support::receive_workflows(this, &server, cx);
            let run = tern_scheduled::testing::workflow_run(jiff::Timestamp::now());
            this.open_workflow_run(run.run.run_id.clone(), window, cx);
            let run = WorkflowEvent::Run(Box::new(run));
            this.receive(&server, Event::Workflows(run), cx);
        });
    });
    draw(cx);
    let [page, inspector] = panes(&workspace, Dock::Right, cx);
    let answer = find("Both start with an index", inspector, cx);
    let end = point(inspector.right() - px(40.), answer.y + px(40.));

    // The page has no text to select, and the drag takes none beside it.
    let under = point(page.center().x, page.bottom() - px(40.));
    let margin = point(page.right() - px(4.), answer.y);
    for text in drag(&[under, margin, end, answer], cx) {
        assert_eq!(text, "");
    }
    for text in drag(&[answer, end, margin, under], cx) {
        let text = text.trim();
        assert!(!text.is_empty() && "Both start with an index.".contains(text));
    }
}

#[test]
fn a_drag_from_beside_the_text_selects_nothing() {
    run("a_drag_from_beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_drag_from_beside_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_terminal(window, cx));
    });
    draw(cx);
    let [chat, _] = panes(&workspace, Dock::Right, cx);
    let rows = rows("Chat", chat, cx);
    let over = [rows[0], rows[3]].map(|row| point(text_x(chat), row.y));
    let drawer = point(chat.center().x, chat.bottom() + px(120.));
    let sidebar = point(px(120.), chat.bottom() - px(120.));
    for from in [drawer, sidebar] {
        assert_eq!(drag(&[from, over[0], over[1]], cx), ["", ""]);
    }
}

#[test]
fn a_click_in_another_pane_acts_there_once() {
    run("a_click_in_another_pane_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_click_in_another_pane_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [chat, _] = panes(&workspace, Dock::Right, cx);
    let source = |cx: &mut VisualTestContext| {
        draw(cx);
        cx.update(|window, _| window.try_find("file-word-wrap").is_some())
    };
    assert!(!source(cx));
    // The press and the release come one after the other, as from a trackpad,
    // or at once.
    for together in [false, true] {
        cx.simulate_click(chat.center(), Modifiers::default());
        let before = source(cx);
        let at = cx.update(|window, cx| {
            if together {
                window.click("file-preview-toggle", cx);
            }
            window.find("file-preview-toggle").bounds().center()
        });
        if !together {
            cx.simulate_click(at, Modifiers::default());
        }
        assert_ne!(source(cx), before);
    }
}

#[test]
fn a_dialog_over_the_panes_selects_apart() {
    run("a_dialog_over_the_panes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_dialog_over_the_panes_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [chat, file] = panes(&workspace, Dock::Right, cx);
    // Whichever pane has the selection when it opens.
    for (whose, pane) in [("Chat", chat), ("File", file)] {
        let from = point(text_x(pane), pane.center().y - px(100.));
        let to = from + point(px(0.), px(160.));
        only(whose, &drag(&[from, to], cx)[0]);
        cx.update(|window, cx| {
            window.open_dialog(cx, |dialog, _, _| {
                let text = lines("Dialog", 1..=20);
                dialog.child(TextView::markdown("dialog-text", text).selectable(true))
            });
        });
        draw(cx);
        assert_eq!(selected(cx), "");
        let middle = point(px(700.), px(300.));
        for text in drag(&[middle, point(middle.x, px(420.)), from], cx) {
            only("Dialog", &text);
        }
        cx.update(|window, cx| window.close_dialog(cx));
        draw(cx);
        only(whose, &drag(&[from, to], cx)[0]);
    }
}

#[test]
fn a_press_on_a_dialog_over_another_pane_lands_there_once() {
    run("a_press_on_a_dialog_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn a_press_on_a_dialog_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let presses = Rc::new(Cell::new(0));
    cx.update(|window, cx| {
        let presses = presses.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let presses = presses.clone();
            let count = move |_: &MouseDownEvent, _: &mut Window, _: &mut App| {
                presses.set(presses.get() + 1);
            };
            let counts = div().h(px(200.)).debug_selector(|| "counts".into());
            dialog.child(counts.on_mouse_down(MouseButton::Left, count))
        });
    });
    draw(cx);
    let dialog = cx.debug_bounds("counts").unwrap();
    let [chat, _] = panes(&workspace, Dock::Right, cx);
    assert!(chat.contains(&dialog.center()));
    for pane in [TextPane::Main, TextPane::Tools] {
        workspace.read_with(cx, |this, _| this.text_panes.active.set(pane));
        draw(cx);
        cx.simulate_click(dialog.center(), Modifiers::default());
        assert_eq!(presses.take(), 1);
        // The pane under the dialog was not pressed.
        let active = workspace.read_with(cx, |this, _| this.text_panes.active.get());
        assert!(active == pane);
    }
}

#[test]
fn nothing_is_left_over_what_a_pane_shows() {
    run("nothing_over_a_pane_in_scratch");
}

/// AppKit gives a web view the pointer only while nothing of the window's is
/// over it, so a pane that kept an area over its own would leave a browser tab
/// or an agent's page without clicks, the wheel and pinches.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn nothing_over_a_pane_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_panes(Dock::Right, cx);
    let [chat, file] = panes(&workspace, Dock::Right, cx);
    let bare = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            let areas = this.text_panes.areas.borrow();
            let areas = areas.iter().map(|area| area.as_ref().unwrap());
            areas.map(|area| area.over.is_none()).collect::<Vec<_>>()
        })
    };
    assert_eq!(bare(cx), [true, true]);
    for pane in [file, chat] {
        cx.simulate_click(pane.center(), Modifiers::default());
        assert_eq!(bare(cx), [true, true]);
        draw(cx);
        assert_eq!(bare(cx), [true, true]);
    }
}
