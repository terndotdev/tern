use std::time::Duration;

use gpui_kit::component::input::{EditorState, Position};
use gpui_kit::{
    Bounds, Entity, Hsla, Modifiers, MouseButton, Pixels, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use tern_conversation::minimap::Mark;

use crate::file_panel::FilePanel;
use crate::file_panel::tests::{SVG, Shown, draw, editor, lines, show, window};

/// The minimap on screen.
fn place(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.debug_bounds("file-minimap")
}

fn set_minimap(shown: &Entity<Shown>, on: bool, cx: &mut VisualTestContext) {
    shown.update(cx, |shown, cx| {
        shown.minimap = on;
        cx.notify();
    });
    draw(cx);
}

/// The first row that shows some of itself on screen, and the row that the top
/// of the minimap's frame is at.
fn tops(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> (f64, f64) {
    let editor = editor(shown, cx);
    let on_screen = editor.read_with(cx, |editor, _| {
        -editor.scroll_y_f64() / f64::from(f32::from(editor.line_height().unwrap()))
    });
    let framed = shown.read_with(cx, |shown, cx| {
        let drawn = shown.file.minimap.as_ref().unwrap().read(cx).drawn.unwrap();
        let framed = f32::from(drawn.on_screen.top() - drawn.top);
        (drawn.map.shown(drawn.scrolled).off_top + f64::from(framed)) / 2.
    });
    (on_screen, framed)
}

/// Checks that the frame is over the code on screen, and tells which row that
/// starts with.
#[track_caller]
fn framed(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> f64 {
    let (on_screen, framed) = tops(shown, cx);
    assert!((on_screen - framed).abs() < 1e-3, "{on_screen} {framed}");
    on_screen
}

/// The marks of the row `row`.
fn marks(shown: &Entity<Shown>, row: usize, cx: &mut VisualTestContext) -> Vec<Mark<Hsla>> {
    shown.read_with(cx, |shown, cx| {
        let minimap = shown.file.minimap.as_ref().unwrap().read(cx);
        minimap.rows.marks[&row].to_vec()
    })
}

fn columns(marks: &[Mark<Hsla>]) -> Vec<(usize, usize)> {
    marks.iter().map(|mark| (mark.start, mark.end)).collect()
}

fn update_editor(
    shown: &Entity<Shown>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut EditorState, &mut gpui_kit::Window, &mut gpui_kit::Context<EditorState>),
) {
    let editor = editor(shown, cx);
    cx.update(|window, cx| editor.update(cx, |editor, cx| change(editor, window, cx)));
    draw(cx);
}

fn wheel(at: Bounds<Pixels>, down: f32, across: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollEvent {
        position: at.center(),
        delta: ScrollDelta::Pixels(point(px(-across), px(-down))),
        ..Default::default()
    });
    draw(cx);
}

#[gpui_kit::test]
fn the_frame_stays_over_the_code_on_screen(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", &lines(1, 3_000), cx);
    assert_eq!(framed(&shown, cx), 0.);

    // A scroll over the code.
    let code = editor(&shown, cx).read_with(cx, |editor, _| editor.input_bounds());
    wheel(code, 4_000., 0., cx);
    let scrolled = framed(&shown, cx);
    assert!(scrolled > 100.);

    // A jump to a line, as a link to one and the find make.
    update_editor(&shown, cx, |editor, window, cx| {
        editor.set_cursor_position(Position::new(2_500, 0), window, cx);
    });
    let jumped = framed(&shown, cx);
    assert!((2_450. ..2_500.).contains(&jumped), "{jumped}");

    // An edit that adds lines above makes the file longer and leaves the frame
    // over what shows.
    update_editor(&shown, cx, |editor, window, cx| {
        editor.set_cursor_position(Position::new(0, 0), window, cx);
        editor.insert("new\n".repeat(500), window, cx);
    });
    framed(&shown, cx);

    // The end of the file is the end of the minimap.
    wheel(code, 1_000_000., 0., cx);
    framed(&shown, cx);
    let bottom = place(cx).unwrap().bottom();
    let framed = shown.read_with(cx, |shown, cx| {
        let drawn = shown.file.minimap.as_ref().unwrap().read(cx).drawn.unwrap();
        drawn.on_screen.bottom()
    });
    assert!((bottom - framed).abs() < px(0.1), "{bottom} {framed}");
}

#[gpui_kit::test]
fn it_stands_in_for_the_scrollbar_while_it_shows(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", &lines(1, 3_000), cx);
    /// How far a drag down the right edge of the code scrolls it, where its
    /// scrollbar is, right after a scroll that has the scrollbar show.
    fn drag_at_the_edge(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> f64 {
        update_editor(shown, cx, |editor, _, cx| editor.set_scroll_y_f64(0., cx));
        let code = editor(shown, cx).read_with(cx, |editor, _| editor.input_bounds());
        wheel(code, 40., 0., cx);
        // The code has some space at its right, which the scrollbar is over.
        let at = |down: f32| point(code.right() + px(2.), code.top() + px(down));
        let (left, none) = (MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(at(10.), None, none);
        draw(cx);
        cx.simulate_mouse_down(at(10.), left, none);
        draw(cx);
        cx.simulate_mouse_move(at(150.), left, none);
        draw(cx);
        cx.simulate_mouse_up(at(150.), left, none);
        draw(cx);
        editor(shown, cx).read_with(cx, |editor, _| -editor.scroll_y_f64()) - 40.
    }
    // The minimap is at the panel's edge, with nothing beside it.
    assert_eq!(place(cx).unwrap().right(), px(600.));
    assert_eq!(drag_at_the_edge(&shown, cx), 0.);

    // Without it, the code has its scrollbar again, and loses it as it is back.
    set_minimap(&shown, false, cx);
    assert!(drag_at_the_edge(&shown, cx) > 1_000.);
    set_minimap(&shown, true, cx);
    assert_eq!(drag_at_the_edge(&shown, cx), 0.);

    // So it does in a panel that gets too narrow for the minimap.
    cx.simulate_resize(size(px(300.), px(400.)));
    draw(cx);
    assert!(place(cx).is_none());
    assert!(drag_at_the_edge(&shown, cx) > 1_000.);
}

#[gpui_kit::test]
fn a_drag_reaches_both_ends_of_the_largest_file(cx: &mut TestAppContext) {
    // There is no scrollbar to get there with.
    let (shown, cx) = window("log.txt", &"let one = 1; // Say so\n".repeat(45_000), cx);
    let map = place(cx).unwrap();
    let (left, none) = (MouseButton::Left, Modifiers::default());
    let x = map.center().x;
    let editor = editor(&shown, cx);
    let place = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            let screen = f64::from(f32::from(editor.input_bounds().size.height));
            let furthest = editor.content_height_f64() - screen;
            (-editor.scroll_y_f64(), furthest)
        })
    };
    // Held by the middle of the frame, from the top to the bottom and back.
    cx.simulate_mouse_down(point(x, map.top() + px(10.)), left, none);
    cx.simulate_mouse_move(point(x, map.bottom() - px(1.)), left, none);
    draw(cx);
    let (at, furthest) = place(cx);
    assert!(furthest > 500_000.);
    assert_eq!(at, furthest);
    assert_eq!(framed(&shown, cx).floor(), {
        let line = editor.read_with(cx, |editor, _| editor.line_height().unwrap());
        (furthest / f64::from(f32::from(line))).floor()
    });
    cx.simulate_mouse_move(point(x, map.top() + px(1.)), left, none);
    draw(cx);
    assert_eq!(place(cx).0, 0.);
    cx.simulate_mouse_up(point(x, map.top() + px(1.)), left, none);
}

#[gpui_kit::test]
fn a_press_brings_the_code_there_and_a_drag_takes_it_along(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", &lines(1, 150), cx);
    let map = place(cx).unwrap();
    let on_map = |row: f32| point(map.left() + px(10.), map.top() + px(row * 2.));
    let (left, none) = (MouseButton::Left, Modifiers::default());

    cx.simulate_mouse_down(on_map(100.), left, none);
    draw(cx);
    let pressed = framed(&shown, cx);
    let on_screen = editor(&shown, cx).read_with(cx, |editor, _| {
        editor.input_bounds().size.height / editor.line_height().unwrap()
    });
    assert!((pressed - (100. - f64::from(on_screen) / 2.)).abs() < 0.1);

    // The frame goes with the pointer, also past the minimap's edge.
    let mut away = on_map(80.);
    away.x = px(20.);
    cx.simulate_mouse_move(away, left, none);
    draw(cx);
    assert!((framed(&shown, cx) - (pressed - 20.)).abs() < 0.1);
    cx.simulate_mouse_up(away, left, none);
    cx.simulate_mouse_move(on_map(10.), None, none);
    draw(cx);
    assert!((framed(&shown, cx) - (pressed - 20.)).abs() < 0.1);

    // A button let go of outside of the window does not come up in it.
    cx.simulate_mouse_down(on_map(100.), left, none);
    cx.simulate_mouse_move(on_map(10.), None, none);
    cx.simulate_mouse_move(on_map(40.), left, none);
    draw(cx);
    assert!((framed(&shown, cx) - (pressed - 20.)).abs() > 1.);
    assert!(shown.read_with(cx, |shown, cx| {
        shown.file.minimap.as_ref().unwrap().read(cx).held.is_none()
    }));

    // Nothing of it selects text or moves the cursor.
    let editor = editor(&shown, cx);
    let selected = editor.read_with(cx, |editor, _| editor.selected_range());
    assert_eq!(selected, 0..0);
}

#[gpui_kit::test]
fn a_wheel_over_it_scrolls_the_code_as_over_the_code(cx: &mut TestAppContext) {
    let wide = format!("{}\n", "word ".repeat(100)).repeat(500);
    let (shown, cx) = window("log.txt", &wide, cx);
    let editor = editor(&shown, cx);
    let code = editor.read_with(cx, |editor, _| editor.input_bounds());
    let at = |cx: &mut VisualTestContext| editor.read_with(cx, |editor, _| editor.scroll_offset());
    wheel(code, 300., 0., cx);
    wheel(code, 0., 120., cx);
    let over_code = at(cx);
    assert_eq!(over_code, point(px(-120.), px(-300.)));

    let map = place(cx).unwrap();
    wheel(map, -300., 0., cx);
    wheel(map, 0., -120., cx);
    assert_eq!(at(cx), point(px(0.), px(0.)));
    wheel(map, 300., 0., cx);
    wheel(map, 0., 120., cx);
    assert_eq!(at(cx), over_code);
    // It ends where the code does.
    wheel(map, -10_000., 0., cx);
    assert_eq!(at(cx).y, px(0.));
}

#[gpui_kit::test]
fn it_shows_only_beside_code_that_is_longer_than_the_screen(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.md", &lines(1, 200), cx);
    assert!(place(cx).is_some());

    // Rendered Markdown has no code.
    shown.update(cx, |shown, cx| {
        shown.file.toggle_preview();
        cx.notify();
    });
    draw(cx);
    assert!(place(cx).is_none());
    shown.update(cx, |shown, cx| {
        shown.file.toggle_preview();
        cx.notify();
    });
    draw(cx);
    assert!(place(cx).is_some());

    // A file that comes to fit loses it, and has it again once it is longer.
    show(&shown, &lines(1, 5), false, cx);
    draw(cx);
    assert!(place(cx).is_none());
    show(&shown, &lines(1, 200), false, cx);
    draw(cx);
    assert!(place(cx).is_some());

    // A panel too narrow for it, and one just wide enough.
    cx.simulate_resize(size(px(319.), px(400.)));
    draw(cx);
    assert!(place(cx).is_none());
    cx.simulate_resize(size(px(320.), px(400.)));
    draw(cx);
    assert!(place(cx).is_some());
}

#[gpui_kit::test]
fn a_picture_has_none_until_its_code_shows(cx: &mut TestAppContext) {
    let svg = SVG.replace("<rect", &format!("{}<rect", "\n".repeat(200)));
    let (shown, cx) = window("a.svg", &svg, cx);
    assert!(place(cx).is_none());
    shown.update(cx, |shown, cx| {
        shown.file.toggle_preview();
        cx.notify();
    });
    draw(cx);
    draw(cx);
    assert!(place(cx).is_some());
}

#[gpui_kit::test]
fn it_goes_and_comes_as_its_setting_changes(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", &lines(1, 200), cx);
    let room = |cx: &mut VisualTestContext| {
        editor(&shown, cx).read_with(cx, |editor, _| editor.input_bounds().right())
    };
    let map = place(cx).unwrap();
    // It takes its room from the code and covers none of it.
    assert!(room(cx) <= map.left());
    set_minimap(&shown, false, cx);
    assert!(place(cx).is_none());
    assert!(room(cx) > map.left());
    set_minimap(&shown, true, cx);
    assert_eq!(place(cx), Some(map));
    assert!(room(cx) <= map.left());
}

#[gpui_kit::test]
fn a_file_shows_with_it_from_its_first_frame(cx: &mut TestAppContext) {
    // Code laid out without it and then with it would jump as a file opens.
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, cx| Shown {
        file: FilePanel::new("log.txt".into(), None, lines(1, 2_000), false),
        focus: cx.focus_handle(),
        minimap: true,
        opened: Default::default(),
    });
    assert!(place(cx).is_some());
}

#[gpui_kit::test]
fn an_edit_shows_in_it_at_once(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.rs", &"let one = 1;\n".repeat(200), cx);
    assert_eq!(
        columns(&marks(&shown, 0, cx)),
        [(0, 3), (4, 7), (8, 9), (10, 11), (11, 12)]
    );
    let editor = editor(&shown, cx);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.insert("    longer_word\n", window, cx)
        });
        // The very next frame, with nothing read of its colors yet.
        window.draw(cx).clear(cx);
    });
    let edited = marks(&shown, 0, cx);
    assert_eq!((edited[0].start, edited.last().unwrap().end), (4, 15));
    // The lines after it moved down with the colors they had.
    let moved = marks(&shown, 1, cx);
    draw(cx);
    assert_eq!(marks(&shown, 1, cx), moved);
    assert!(moved[0].color != moved[1].color);
}

#[gpui_kit::test]
fn a_large_file_is_read_again_once_the_user_pauses(cx: &mut TestAppContext) {
    // Read after each letter, the whole of it was read all the time one typed.
    let (shown, cx) = window("a.rs", &"let one = 1;\n".repeat(30_000), cx);
    let read = |cx: &mut VisualTestContext| {
        shown.read_with(cx, |shown, cx| {
            let minimap = shown.file.minimap.as_ref().unwrap().read(cx);
            minimap.colors.found_count
        })
    };
    let before = read(cx);
    for _ in 0..5 {
        update_editor(&shown, cx, |editor, window, cx| {
            editor.insert("a", window, cx)
        });
        cx.executor().advance_clock(Duration::from_millis(100));
        draw(cx);
    }
    assert_eq!(read(cx), before);
    cx.executor().advance_clock(Duration::from_millis(150));
    draw(cx);
    draw(cx);
    assert_eq!(read(cx), before + 1);
}

#[gpui_kit::test]
fn a_wider_minimap_has_the_colors_of_what_it_shows_more(cx: &mut TestAppContext) {
    // Three bytes a column, so a line cut by the bytes of a narrow minimap
    // would leave the rest of the comment in another color.
    let (shown, cx) = window("a.rs", &format!("//{}\n", "─".repeat(100)).repeat(200), cx);
    for width in [360., 800.] {
        cx.simulate_resize(size(px(width), px(400.)));
        draw(cx);
        draw(cx);
        assert_eq!(marks(&shown, 0, cx).len(), 1, "{width}");
    }
}

#[gpui_kit::test]
fn it_has_the_colors_of_the_code_wherever_it_is_scrolled(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.rs", &"let one = \"1\"; // Say\n".repeat(20_000), cx);
    let top = marks(&shown, 0, cx);
    let colors = |marks: &[Mark<Hsla>]| {
        let mut colors: Vec<Hsla> = Vec::new();
        for mark in marks {
            if !colors.contains(&mark.color) {
                colors.push(mark.color);
            }
        }
        colors.len()
    };
    // The keyword, the text, the comment and the rest.
    assert!(colors(&top) >= 4, "{top:?}");
    update_editor(&shown, cx, |editor, _, cx| {
        editor.set_scroll_y_f64(-100_000., cx)
    });
    draw(cx);
    let row = framed(&shown, cx) as usize;
    assert_eq!(marks(&shown, row, cx), top);
}

#[gpui_kit::test]
fn a_line_wraps_in_it_where_the_code_wraps(cx: &mut TestAppContext) {
    let line = format!("  {}\n", "word ".repeat(60));
    let (shown, cx) = window("log.txt", &line.repeat(100), cx);
    assert_eq!(marks(&shown, 1, cx)[0].start, 2);
    let last = |cx: &mut VisualTestContext| marks(&shown, 0, cx).last().unwrap().end;
    let cut_at_the_edge = last(cx);
    cx.update(|window, cx| {
        shown.update(cx, |shown, cx| {
            shown.file.toggle_word_wrap(window, cx);
            cx.notify();
        })
    });
    draw(cx);
    draw(cx);
    framed(&shown, cx);
    let (rows, row_end) = editor(&shown, cx).read_with(cx, |editor, _| {
        let map = editor.display_map();
        let next = gpui_kit::component::input::DisplayPoint::new(1, 0);
        (
            map.buffer_line_to_display_row_range(0).unwrap(),
            map.display_pos_to_buffer_pos(next).col,
        )
    });
    assert!(rows.len() > 1, "the line wraps");
    // Its first row ends with the last word before the wrap, and its next one
    // starts below its first word.
    assert_eq!(last(cx), (row_end - 1).min(cut_at_the_edge));
    assert_eq!(marks(&shown, 1, cx)[0].start, 2);
}
