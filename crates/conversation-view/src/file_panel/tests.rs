use std::rc::Rc;

use gpui_kit::component::input::{self, EditorState, Position, RopeExt as _};
use gpui_kit::{
    Context, Entity, EntityInputHandler as _, FocusHandle, IntoElement, Modifiers, Render,
    ScrollDelta, ScrollEvent, SharedString, TestAppContext, VisualTestContext, Window, point, px,
    size,
};
use tern_conversation::file_save::SaveTarget;
use tern_ui::Sends;

// Not a glob: gpui's own `test` would stand in for the standard one.
use crate::images::ImageAsk;

use super::{FileMenu, FilePanel, FileSource, Origin, Saver};

pub(super) const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20"/></svg>"#;

pub(super) struct Shown {
    pub file: FilePanel,
    pub focus: FocusHandle,
    /// Whether the user has the minimap on.
    pub minimap: bool,
    /// The images opened in the viewer, by name.
    pub opened: Vec<SharedString>,
}

impl Render for Shown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = FileMenu {
            minimap: self.minimap,
            open_viewer: Some(Sends::new(
                cx.weak_entity(),
                window.window_handle(),
                |ask| ask,
                |this: &mut Self, ask, _, _| {
                    let ImageAsk::View { items, .. } = ask else {
                        panic!("a diagram has no menu there");
                    };
                    this.opened
                        .extend(items.iter().map(|item| item.name.clone()));
                },
            )),
            ..FileMenu::default()
        };
        self.file.render(menu, &self.focus, window, cx)
    }
}

/// A window that shows the file `name`, which the user may edit.
pub(super) fn window<'a>(
    name: &str,
    contents: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Shown>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let source = FileSource {
        server: "ws://a".into(),
        cwd: "/project".into(),
    };
    let file = FilePanel::new(name.into(), None, contents.into(), false)
        .read_from(Origin::Server(source))
        .editable(target(name), Rc::new(|_, _, _| {}));
    let (shown, cx) = cx.add_window_view(|_, cx| Shown {
        file,
        focus: cx.focus_handle(),
        minimap: true,
        opened: Vec::new(),
    });
    cx.simulate_resize(size(px(600.), px(400.)));
    draw(cx);
    (shown, cx)
}

fn target(name: &str) -> SaveTarget {
    SaveTarget::of_read("ws://a", "/project", name, false, false).unwrap()
}

pub(super) fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

pub(super) fn editor(shown: &Entity<Shown>, cx: &mut VisualTestContext) -> Entity<EditorState> {
    shown.read_with(cx, |shown, _| shown.file.editor.clone().unwrap())
}

/// Shows `text` as a refresh does, with the file still the user's to edit.
pub(super) fn show(shown: &Entity<Shown>, text: &str, truncated: bool, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        shown.update(cx, |shown, cx| {
            let name = shown.file.path().to_string();
            let save: Option<(SaveTarget, Saver)> =
                (!truncated).then(|| (target(&name), Rc::new(|_: &_, _, _: &mut _| {}) as Saver));
            shown
                .file
                .show_text(text.into(), truncated, save, window, cx);
            cx.notify();
        })
    });
    draw(cx);
}

/// The lines `first` to `last`, one number each.
pub(super) fn lines(first: u32, last: u32) -> String {
    (first..=last)
        .map(|line| format!("line {line}\n"))
        .collect()
}

#[gpui_kit::test]
fn a_file_read_again_stays_scrolled_with_its_cursor_and_wrapping(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", &lines(1, 200), cx);
    let editor = editor(&shown, cx);
    cx.update(|window, cx| {
        shown.update(cx, |shown, cx| shown.file.toggle_word_wrap(window, cx));
        editor.update(cx, |editor, cx| {
            let at = editor.text().position_to_offset(&Position::new(60, 3));
            editor.set_selected_range(at..at, cx);
            editor.set_scroll_offset(point(px(0.), px(-900.)), cx);
        });
    });
    draw(cx);
    let place = |cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            (editor.cursor_position(), editor.scroll_offset())
        })
    };
    let before = place(cx);
    assert_eq!(before.0, Position::new(60, 3));
    assert!(before.1.y < px(-800.));

    show(&shown, &lines(1001, 1200), false, cx);
    assert_eq!(place(cx), before);
    let (text, wraps) = shown.read_with(cx, |shown, cx| {
        (shown.file.text(cx), shown.file.wraps_lines())
    });
    assert_eq!(text, lines(1001, 1200));
    assert!(wraps);
    // It is the same editor, so the keys that were in it stay in it.
    assert!(shown.read_with(cx, |shown, _| shown.file.editor.as_ref() == Some(&editor)));

    // Shorter than the place it was at, it shows its end.
    show(&shown, "one\ntwo", false, cx);
    let (cursor, _) = place(cx);
    assert_eq!(cursor.line, 1);
}

#[gpui_kit::test]
fn undo_does_not_bring_back_what_a_refresh_replaced(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.txt", "before", cx);
    let editor = editor(&shown, cx);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.insert("typed ", window, cx);
        })
    });
    show(&shown, "read again", false, cx);
    cx.dispatch_action(input::Undo);
    draw(cx);
    let text = shown.read_with(cx, |shown, cx| shown.file.text(cx));
    assert_eq!(text, "read again");

    // Read as it shows, it keeps the history.
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| editor.insert("typed ", window, cx));
    });
    let typed = shown.read_with(cx, |shown, cx| shown.file.text(cx));
    show(&shown, &typed, false, cx);
    cx.dispatch_action(input::Undo);
    draw(cx);
    let text = shown.read_with(cx, |shown, cx| shown.file.text(cx));
    assert_eq!(text, "read again");
}

#[gpui_kit::test]
fn a_refresh_leaves_a_file_as_its_code_or_as_it_looks(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.md", "# Before", cx);
    let rendered =
        |cx: &mut VisualTestContext| shown.read_with(cx, |shown, _| shown.file.showing_markdown);
    show(&shown, "# After", false, cx);
    assert!(!rendered(cx));
    shown.update(cx, |shown, _| shown.file.toggle_preview());
    show(&shown, "# Later", false, cx);
    assert!(rendered(cx));
    // One cut short has only its code to show.
    show(&shown, "# Lat", true, cx);
    assert!(!rendered(cx));
}

#[gpui_kit::test]
fn rendered_markdown_read_again_stays_scrolled(cx: &mut TestAppContext) {
    let text = |from: u32| lines(from, from + 100).replace('\n', "\n\n");
    let (shown, cx) = window("a.md", &text(1), cx);
    shown.update(cx, |shown, cx| {
        shown.file.toggle_preview();
        cx.notify();
    });
    draw(cx);
    let top = |cx: &mut VisualTestContext| cx.debug_bounds("file-markdown-text").unwrap().top();
    let before = top(cx);
    cx.simulate_event(ScrollEvent {
        position: point(px(300.), px(200.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-500.))),
        ..Default::default()
    });
    draw(cx);
    let scrolled = top(cx);
    assert_eq!(scrolled, before - px(500.));
    show(&shown, &text(1001), false, cx);
    assert_eq!(top(cx), scrolled);
}

#[gpui_kit::test]
fn a_click_on_a_diagram_of_rendered_markdown_opens_it(cx: &mut TestAppContext) {
    let text = "```mermaid\nflowchart LR\n  A --> B\n```\n\n```mermaid\nno diagram\n```\n";
    let (shown, cx) = window("a.md", text, cx);
    shown.update(cx, |shown, cx| {
        shown.file.toggle_preview();
        cx.notify();
    });
    draw(cx);
    let opened = |cx: &mut VisualTestContext| shown.read_with(cx, |shown, _| shown.opened.clone());
    // The other is not one that can be drawn, and shows as its code.
    let (text, diagram) = (
        cx.debug_bounds("file-markdown-text").unwrap(),
        cx.debug_bounds("diagram").unwrap(),
    );
    let under = point(text.left() + px(60.), diagram.bottom() + px(80.));
    assert!(text.contains(&under));
    cx.simulate_click(under, Modifiers::none());
    assert!(opened(cx).is_empty());
    cx.simulate_click(diagram.center(), Modifiers::none());
    assert_eq!(opened(cx), ["Mermaid diagram"]);
}

#[gpui_kit::test]
fn a_picture_read_again_shows_until_the_new_one_is_drawn(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.svg", SVG, cx);
    let drawn =
        |cx: &mut VisualTestContext| cx.debug_bounds("svg-preview").map(|bounds| bounds.size);
    assert_eq!(drawn(cx), Some(size(px(40.), px(20.))));
    cx.update(|window, cx| {
        shown.update(cx, |shown, cx| {
            let larger = SVG.replace("40", "60");
            shown.file.show_text(larger, false, None, window, cx);
            cx.notify();
        });
        // The frame before the new one is drawn.
        window.draw(cx).clear(cx);
    });
    assert_eq!(drawn(cx), Some(size(px(40.), px(20.))));
    draw(cx);
    assert_eq!(drawn(cx), Some(size(px(60.), px(20.))));
}

#[gpui_kit::test]
fn a_file_cut_short_is_read_only_until_it_is_whole_again(cx: &mut TestAppContext) {
    let (shown, cx) = window("log.txt", "one\n", cx);
    let editable = |cx: &mut VisualTestContext| {
        shown.read_with(cx, |shown, _| shown.file.save_target().is_some())
    };
    show(&shown, "one\ntwo\n", true, cx);
    assert!(!editable(cx));
    assert!(shown.read_with(cx, |shown, _| shown.file._changes.is_none()));
    show(&shown, "one\n", false, cx);
    assert!(editable(cx));
    assert!(shown.read_with(cx, |shown, _| shown.file._changes.is_some()));
}

#[gpui_kit::test]
fn a_character_being_composed_counts_until_it_is_whole(cx: &mut TestAppContext) {
    let (shown, cx) = window("a.txt", "", cx);
    let editor = editor(&shown, cx);
    let composing = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| shown.update(cx, |shown, cx| shown.file.is_composing(window, cx)))
    };
    assert!(!composing(cx));
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.replace_and_mark_text_in_range(None, "ㅎ", None, window, cx)
        })
    });
    assert!(composing(cx));
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.replace_text_in_range(None, "한", window, cx)
        })
    });
    assert!(!composing(cx));
}

#[test]
fn a_file_is_one_by_its_whole_path_and_by_the_one_from_its_folder() {
    let source = |cwd: &str| {
        Origin::Server(FileSource {
            server: "ws://a".into(),
            cwd: cwd.into(),
        })
    };
    let place = |path: &str, origin| {
        FilePanel::new(path.into(), None, String::new(), false)
            .read_from(origin)
            .place()
    };
    let whole = place("/project/src/a.rs", source("/project"));
    assert_eq!(place("src/a.rs", source("/project")), whole);
    assert_ne!(place("/project/src/a.rs", source("/other")), whole);
    assert_ne!(place("/project/src/a.rs", Origin::ThisComputer), whole);
    // One that a message carries is nowhere to be read again.
    let carried = FilePanel::new("a.rs".into(), None, String::new(), false);
    assert_eq!(carried.place(), None);
}
