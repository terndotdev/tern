//! The minimap at the right edge of a file's code, left of the scrollbar, as VS
//! Code has one: the whole file drawn small, a line of code a line of marks in
//! its colors, with a frame around the lines on screen. A press or a drag on it
//! scrolls the code there. Where everything is on it is worked out in
//! [`tern_conversation::minimap`].
//!
//! It takes its room from the code. The editor has a column free at its right
//! edge, and its scrollbar, which would stand between the two, is drawn here in
//! that column. Only the rows it has room for are read, and they are kept from
//! one frame to the next.

mod colors;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::input::{EditorScrollbarContext, EditorScrollbarRenderer};
use gpui_kit::base::{Scrollbar, ScrollbarHandle as _};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{DisplayPoint, Editor, EditorState, RopeExt as _, TabSize};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::minimap::{Held, Map, Mark, marks};
use tern_ui::redraw::after_frame;
use tern_ui::room::in_room;

use colors::{Colors, Wanted};

/// The least width of a file, with 16px text, that a minimap shows in. It is
/// under the 360px that the tool panel is at least, so a file in a tab of its
/// own has one at any size of the panel. What is narrower is a file beside the
/// tree of the Files tab, or in a small window, and it needs its room for code.
const LEAST: Rems = Rems(20.);

/// The share of the file's width that the minimap takes, and the least and the
/// most of it. With the scrollbar beside it, that leaves the code about
/// five sixths of the narrowest file and more of a wider one.
const SHARE: f32 = 0.125;
const NARROWEST: Pixels = px(40.);
const WIDEST: Pixels = px(96.);

/// Between the code's edge and the marks.
const INSET: Pixels = px(4.);

/// How high a row is, and the part of it that its marks fill. A column of the
/// code is a pixel wide.
const ROW: f32 = 2.;
const FILLED: f32 = 0.75;

/// How strong the marks are. They are solid, so in the full color of the text
/// they would stand out more than the code.
const STRENGTH: f32 = 0.6;

/// The editor's space over and under the text, until it is laid out and tells
/// how high its text is.
const AROUND: Pixels = px(16.);

/// How many times the rows in sight are read for their colors beyond them, on
/// either side. The next ones are read once less than half as many as in sight
/// are left on a side, so a scroll does not come to rows without colors.
const AHEAD: usize = 2;

/// The minimap of one editor.
pub(super) struct Minimap {
    editor: Entity<EditorState>,
    colors: Colors,
    rows: Rows,
    /// What the editor told of its scrollbar as it was last laid out.
    scrollbar: Rc<RefCell<Option<EditorScrollbarContext>>>,
    /// Has the editor tell it, and draw only the scrollbar along its bottom.
    hand_over: EditorScrollbarRenderer,
    /// How much higher the room for the file is than the text on screen, such
    /// as by the editor's find.
    around: Pixels,
    drawn: Option<Drawn>,
    held: Option<Held>,
}

/// Where the last frame had the minimap.
#[derive(Clone, Copy)]
struct Drawn {
    map: Map,
    /// How many rows the code was scrolled.
    scrolled: f64,
    /// How high a row of the code is.
    line_height: Pixels,
    top: Pixels,
    /// The frame around the rows on screen.
    on_screen: Bounds<Pixels>,
}

/// The rows read so far, by their number, and what they were read of.
#[derive(Default)]
struct Rows {
    key: Option<RowsKey>,
    marks: HashMap<usize, Rc<[Mark<Hsla>]>>,
}

#[derive(Clone, PartialEq)]
struct RowsKey {
    version: usize,
    found_count: usize,
    foreground: Hsla,
    columns: usize,
}

/// What a frame draws, worked out once the editor is laid out in it.
struct Frame {
    bounds: Bounds<Pixels>,
    /// Over the minimap and the scrollbar, and over the minimap alone.
    column: Hitbox,
    hitbox: Hitbox,
    marks: Vec<(Pixels, Rc<[Mark<Hsla>]>)>,
    drawn: Drawn,
    mark_height: Pixels,
    scrollbar: AnyElement,
}

/// The code that `code` makes of the editor of `minimap`, with the minimap
/// beside it where there is room for one and the file is longer than the
/// screen. `view` is what draws it.
pub(super) fn beside(
    minimap: Entity<Minimap>,
    view: EntityId,
    code: impl Fn() -> Editor + 'static,
) -> impl IntoElement {
    in_room(move |room, window, cx| {
        let room = room.size;
        let width = minimap.read(cx).width_in(room, window, cx);
        minimap.update(cx, |minimap, cx| {
            let hand_over = width.map(|_| minimap.hand_over.clone());
            if width.is_none() {
                minimap.held = None;
            }
            (minimap.editor).update(cx, |editor, _| editor.set_scrollbar_renderer(hand_over));
        });
        let column = width.map(|width| width + Scrollbar::width());
        // The editor knows how many rows it has and shows only once it is laid
        // out. A file that starts or stops to fit is drawn again.
        let laid_out = minimap.clone();
        let check = canvas(
            |_, _, _| {},
            move |_, (), window, cx| {
                laid_out.update(cx, |minimap, cx| {
                    let text = minimap.editor.read(cx).input_bounds();
                    minimap.around = room.height - text.size.height;
                });
                if laid_out.read(cx).width_in(room, window, cx) != width {
                    after_frame(view, cx);
                }
            },
        );
        div()
            .relative()
            .size_full()
            .child(code().when_some(column, |code, column| code.pr(column)))
            .children(column.map(|column| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(column)
                    .child(minimap.clone())
            }))
            .child(check.absolute().size_0())
    })
}

impl Minimap {
    /// The minimap of `editor`, which colors its code as `language`.
    pub fn new(editor: Entity<EditorState>, language: Option<&'static str>) -> Self {
        let scrollbar = Rc::new(RefCell::new(None));
        let told = scrollbar.clone();
        let id = editor.entity_id();
        Self {
            editor,
            colors: Colors::new(language),
            rows: Rows::default(),
            scrollbar,
            hand_over: Rc::new(move |context: EditorScrollbarContext, _, _| {
                let along = context.axis().has_horizontal().then(|| {
                    Scrollbar::horizontal(&context)
                        .id(("file-scrollbar-across", id))
                        .placement(context.placement())
                });
                *told.borrow_mut() = Some(context);
                match along {
                    Some(along) => along.into_any_element(),
                    None => Empty.into_any_element(),
                }
            }),
            around: AROUND,
            drawn: None,
            held: None,
        }
    }

    pub fn is_of(&self, editor: &Entity<EditorState>) -> bool {
        self.editor == *editor
    }

    /// How wide the minimap is in a `room` for the file, or `None` where it
    /// does not show: in a narrow one, or with the whole file on screen.
    ///
    /// Lines that wrap can take more rows beside the minimap than without it.
    /// A file that fits only without it stays as it is, since more rows never
    /// fit where fewer do not.
    fn width_in(&self, room: Size<Pixels>, window: &Window, cx: &App) -> Option<Pixels> {
        if room.width < LEAST.to_pixels(window.rem_size()) {
            return None;
        }
        let editor = self.editor.read(cx);
        // The editor has no rows before it is laid out, and only lines.
        let rows = match editor.display_map().wrap_row_count() {
            0 => editor.text().lines_len(),
            _ => editor.display_map().display_row_count(),
        };
        let line_height = (editor.line_height()).unwrap_or_else(|| cx.theme().mono_font_size * 1.5);
        let fits = line_height * rows as f32 <= room.height - self.around;
        let width = (room.width * SHARE).clamp(NARROWEST, WIDEST).round();
        (!fits).then_some(width)
    }

    /// Lays out the minimap in `column`, beside the editor laid out just now.
    fn lay_out(
        &mut self,
        column: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Frame> {
        let context = self.scrollbar.borrow().clone()?;
        let line_height = self.editor.read(cx).line_height()?;
        let track = context.viewport_bounds();
        let bounds = Bounds::from_corners(
            column.origin,
            point(column.right() - Scrollbar::width(), column.bottom()),
        );
        // Whole pixels of the screen, so that no row is blurred.
        let scale = window.scale_factor();
        let snapped = |length: f32| (length * scale).round() / scale;
        let row = snapped(ROW);
        let line = f64::from(f32::from(line_height));
        let text_height = context.scroll_viewport_size().height;
        let around = f64::from(f32::from(track.size.height - text_height));
        let map = Map::new(
            (context.content_height_f64() - around) / line,
            f64::from(f32::from(text_height)) / line,
            f64::from(row),
            f64::from(f32::from(bounds.size.height)),
        );
        let scrolled = -context.scroll_y_f64() / line;
        let shown = map.shown(scrolled);
        let on_screen = Bounds::new(
            point(bounds.left(), bounds.top() + px(shown.frame_top as f32)),
            size(bounds.size.width, px(shown.frame_height as f32)),
        );
        let drawn = Drawn {
            map,
            scrolled,
            line_height,
            top: bounds.top(),
            on_screen,
        };
        self.drawn = Some(drawn);

        let off_top = snapped(shown.off_top as f32);
        let count = self.editor.read(cx).display_map().display_row_count();
        let in_sight = map.rows_in_sight(scrolled, count);
        let columns = f32::from(bounds.size.width - INSET * 2.) as usize;
        self.read_colors(&in_sight, count, cx);
        let marks = (self.read_rows(in_sight.clone(), columns, cx).into_iter())
            .zip(in_sight)
            .map(|(marks, at)| (bounds.top() + px(at as f32 * row - off_top), marks))
            .collect();

        let over_column = window.insert_hitbox(column, HitboxBehavior::BlockMouse);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut scrollbar = Scrollbar::vertical(&context)
            .id(("file-scrollbar", self.editor.entity_id()))
            .placement(context.placement())
            .viewport_bounds(Bounds::from_corners(
                track.origin,
                point(column.right(), track.bottom()),
            ))
            .into_any_element();
        scrollbar.prepaint_as_root(track.origin, track.size.into(), window, cx);
        Some(Frame {
            bounds,
            column: over_column,
            hitbox,
            marks,
            drawn,
            mark_height: px((row * FILLED * scale).floor().max(1.) / scale),
            scrollbar,
        })
    }

    /// Reads the colors around the rows `in_sight` of `count`, unless they are
    /// known or being read.
    fn read_colors(&mut self, in_sight: &Range<usize>, count: usize, cx: &mut Context<Self>) {
        let theme: Arc<HighlightTheme> = cx.theme().highlight_theme.clone();
        let around =
            |rows: usize| in_sight.start.saturating_sub(rows)..(in_sight.end + rows).min(count);
        let version = self.editor.read(cx).display_map().version();
        if !(self.colors).lacks(&around(in_sight.len() / 2), version, &theme) {
            return;
        }
        let rows = around(in_sight.len() * AHEAD);
        let editor = self.editor.read(cx);
        let (map, text) = (editor.display_map(), editor.text());
        let wraps = map.wrap_row_count() > map.buffer_line_count();
        let byte_of = |row: usize| {
            let start = start_of(editor, row);
            text.line_start_offset(start.line) + start.col
        };
        let end = match rows.end < count {
            true => byte_of(rows.end),
            false => text.len(),
        };
        let wanted = Wanted {
            text: text.clone(),
            version,
            bytes: byte_of(rows.start)..end,
            rows,
            // As far as the widest minimap shows, so that a wider one has the
            // colors too. A character is four bytes at most.
            line_length: (!wraps).then_some(f32::from(WIDEST) as usize * 4),
        };
        self.colors.read(wanted, theme, cx);
    }

    /// The marks of `rows`, read where they are not known.
    fn read_rows(&mut self, rows: Range<usize>, columns: usize, cx: &App) -> Vec<Rc<[Mark<Hsla>]>> {
        let editor = self.editor.read(cx);
        let version = editor.display_map().version();
        let key = RowsKey {
            version,
            found_count: self.colors.found_count,
            foreground: cx.theme().foreground,
            columns,
        };
        if self.rows.key.as_ref() != Some(&key) {
            self.rows = Rows {
                key: Some(key),
                marks: HashMap::new(),
            };
        }
        // Rows scrolled past are read again when they come back.
        let room = rows.len() * 4;
        if self.rows.marks.len() > room {
            self.rows.marks.retain(|row, _| rows.contains(row));
        }
        let text = editor.text();
        let tab = TabSize::default().tab_size;
        // The rows of a long line that wraps are all of one line, which is
        // compared with what it was once.
        let mut line_read = None;
        let mut read = |row: usize| -> Rc<[Mark<Hsla>]> {
            let start = start_of(editor, row);
            let line = text.line_start_offset(start.line);
            // The rest of a line that wraps starts below its first word.
            let indent = match start.col {
                0 => 0,
                _ => (text.slice_line(start.line).chars())
                    .take(columns)
                    .take_while(|character| *character == ' ')
                    .count(),
            };
            let end = match row + 1 < editor.display_map().display_row_count() {
                true => Some(start_of(editor, row + 1)).filter(|next| next.line == start.line),
                false => None,
            };
            let end = end.map_or_else(|| text.line_end_offset(start.line), |next| line + next.col);
            let (_, was) = (line_read.filter(|(line, _)| *line == start.line))
                .unwrap_or_else(|| (start.line, self.colors.line_read(text, version, start.line)));
            line_read = Some((start.line, was));
            let color_at = (self.colors).of_row(was, start.col, cx.theme().foreground);
            let row = text.slice(line + start.col..end.max(line + start.col));
            marks(row.chars(), indent, columns, tab, color_at).into()
        };
        let marks = &mut self.rows.marks;
        rows.map(|row| marks.entry(row).or_insert_with(|| read(row)).clone())
            .collect()
    }

    /// Paints what was laid out, and listens to the pointer over it.
    fn paint(frame: Frame, minimap: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let info = cx.theme().info;
        let left = frame.bounds.left() + INSET;
        window.with_content_mask(
            Some(ContentMask {
                bounds: frame.bounds,
            }),
            |window| {
                for (top, marks) in &frame.marks {
                    for mark in marks.iter() {
                        let place = Bounds::from_corners(
                            point(left + px(mark.start as f32), *top),
                            point(left + px(mark.end as f32), *top + frame.mark_height),
                        );
                        window.paint_quad(fill(place, mark.color.opacity(STRENGTH)));
                    }
                }
                window.paint_quad(quad(
                    frame.drawn.on_screen,
                    px(3.),
                    info.opacity(0.14),
                    px(1.),
                    info,
                    BorderStyle::Solid,
                ));
            },
        );
        window.set_cursor_style(CursorStyle::PointingHand, &frame.hitbox);
        let mut scrollbar = frame.scrollbar;
        scrollbar.paint(window, cx);

        let (pressed, hitbox) = (minimap.clone(), frame.hitbox);
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            let left = event.button == MouseButton::Left;
            if phase.bubble() && left && hitbox.is_hovered(window) {
                // What has the focus keeps it, and nothing is selected.
                window.prevent_default();
                cx.stop_propagation();
                pressed.update(cx, |minimap, cx| minimap.press(event.position.y, cx));
            }
        });
        let dragged = minimap.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if !phase.bubble() || dragged.read(cx).held.is_none() {
                return;
            }
            dragged.update(cx, |minimap, cx| match event.pressed_button {
                Some(MouseButton::Left) => minimap.drag(event.position.y, cx),
                // It was let go of where the window does not hear of it.
                _ => minimap.held = None,
            });
        });
        let released = minimap.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() && event.button == MouseButton::Left {
                released.update(cx, |minimap, _| minimap.held = None);
            }
        });
        let (scrolled, column) = (minimap.clone(), frame.column);
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase.bubble() && column.should_handle_scroll(window) {
                cx.stop_propagation();
                scrolled.update(cx, |minimap, cx| minimap.wheel(event, cx));
            }
        });
    }

    /// Takes hold of the frame, or first brings the place under the pointer to
    /// the middle of the screen.
    fn press(&mut self, pointer: Pixels, cx: &mut Context<Self>) {
        let Some(drawn) = self.drawn else {
            return;
        };
        let pointer = f64::from(f32::from(pointer - drawn.top));
        let (scrolled, held) = drawn.map.press(pointer, drawn.scrolled);
        self.held = Some(held);
        self.scroll_to(scrolled, drawn, cx);
    }

    /// Scrolls the code as far as the frame goes with the pointer.
    fn drag(&mut self, pointer: Pixels, cx: &mut Context<Self>) {
        let (Some(drawn), Some(held)) = (self.drawn, self.held) else {
            return;
        };
        let pointer = f64::from(f32::from(pointer - drawn.top));
        self.scroll_to(drawn.map.drag(held, pointer), drawn, cx);
    }

    fn scroll_to(&self, scrolled: f64, drawn: Drawn, cx: &mut Context<Self>) {
        let y = -scrolled * f64::from(f32::from(drawn.line_height));
        self.editor
            .update(cx, |editor, cx| editor.set_scroll_y_f64(y, cx));
    }

    /// Scrolls the code as the wheel does over it.
    fn wheel(&self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let (Some(drawn), Some(context)) = (self.drawn, self.scrollbar.borrow().clone()) else {
            return;
        };
        let by = event.delta.pixel_delta(drawn.line_height);
        let at = context.offset();
        context.set_offset(point(at.x + by.x, at.y));
        // This keeps both directions within what there is to scroll.
        self.editor.update(cx, |editor, cx| {
            editor.scroll_by_y_f64(f64::from(f32::from(by.y)), cx);
            cx.notify();
        });
    }
}

/// Where in the text the row `row` starts.
fn start_of(editor: &EditorState, row: usize) -> gpui_kit::component::input::BufferPoint {
    (editor.display_map()).display_pos_to_buffer_pos(DisplayPoint::new(row, 0))
}

impl Render for Minimap {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (minimap, painted) = (cx.entity(), cx.entity());
        div()
            .id("file-minimap")
            .debug_selector(|| "file-minimap".into())
            .role(Role::Image)
            .aria_label(crate::text::t(cx).minimap)
            .size_full()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        minimap.update(cx, |minimap, cx| minimap.lay_out(bounds, window, cx))
                    },
                    move |_, frame, window, cx| {
                        if let Some(frame) = frame {
                            Self::paint(frame, &painted, window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }
}
