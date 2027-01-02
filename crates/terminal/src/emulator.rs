//! The screen of one terminal: a VT emulator fed the shell's output, and
//! what it shows, ready to draw.
//!
//! `alacritty_terminal` keeps the grid, the scrollback and the modes and
//! parses the output. This module adds what tern needs around it: the
//! theme's colors, the answers the emulator owes the program, and the
//! visible rows as runs of one style.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{
    Color as AnsiColor, CursorShape as AnsiCursorShape, NamedColor, Processor, Rgb as AnsiRgb,
};

use super::grid::GridSize;
use super::keys::{KeyModes, MouseModes};

/// A color as red, green and blue.
pub type Rgb = [u8; 3];

/// The colors a terminal draws with, from the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// The 16 standard colors: black, red, green, yellow, blue, magenta,
    /// cyan and white, then their bright forms.
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
}

/// A run of cells in one style on one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// The column it starts at.
    pub col: u16,
    /// How many columns it covers. A wide character covers two.
    pub cells: u16,
    pub text: String,
    pub fg: Rgb,
    /// `None` for the terminal's own background.
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    HollowBlock,
}

/// Where the cursor shows, and the character under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    /// Two columns for a wide character.
    pub cells: u16,
    pub text: String,
    /// The character's own color, which a block cursor draws it on.
    pub fg: Rgb,
}

/// What the terminal shows now: the visible rows only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub size: GridSize,
    /// Each visible row's runs, left to right. Blank cells on the default
    /// background are left out.
    pub rows: Vec<Vec<Span>>,
    pub cursor: Option<Cursor>,
    /// Whether the view is scrolled up into the history.
    pub scrolled: bool,
}

/// What a drag selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    /// Whole words, as a double click.
    Word,
    /// Whole lines, as a triple click.
    Line,
}

/// Collects what the emulator asks of the app while it parses.
#[derive(Clone, Default)]
struct Listener(Rc<RefCell<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        if matches!(
            event,
            Event::PtyWrite(_)
                | Event::ColorRequest(..)
                | Event::TextAreaSizeRequest(_)
                | Event::Title(_)
                | Event::ResetTitle
        ) {
            self.0.borrow_mut().push(event);
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.cols)
    }
}

pub struct Emulator {
    term: Term<Listener>,
    parser: Processor,
    events: Listener,
    palette: Palette,
    size: GridSize,
    /// How many lines of history it keeps above its screen.
    lines: usize,
    /// A cell's size in whole pixels, for a program that asks.
    cell_pixels: (u16, u16),
    replies: Vec<String>,
    title: Option<String>,
    frame: Option<Arc<Frame>>,
}

impl Emulator {
    /// Keeps `lines` lines of history above its screen.
    pub fn new(size: GridSize, palette: Palette, lines: usize) -> Self {
        let events = Listener::default();
        let size = size.drawable();
        Self {
            term: new_term(size, lines, events.clone()),
            parser: Processor::new(),
            events,
            palette,
            size,
            lines,
            cell_pixels: (0, 0),
            replies: Vec::new(),
            title: None,
            frame: None,
        }
    }

    /// Starts over with an empty screen and no history, as for a snapshot
    /// the server sends again.
    pub fn reset(&mut self) {
        self.events.0.borrow_mut().clear();
        self.term = new_term(self.size, self.lines, self.events.clone());
        self.parser = Processor::new();
        self.replies.clear();
        self.title = None;
        self.frame = None;
    }

    /// Keeps `lines` lines of history from now on, the last of them where it has more.
    pub fn keep_lines(&mut self, lines: usize) {
        if self.term.history_size() > lines {
            // What it selects may be gone.
            self.term.selection = None;
        }
        self.lines = lines;
        self.term.set_options(config(lines));
        self.frame = None;
    }

    /// Parses output from the shell.
    pub fn feed(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        self.parser.advance(&mut self.term, data.as_bytes());
        // Output that scrolls below fixed lines moves a view scrolled back
        // past the oldest line there is. Scrolling by nothing brings it back.
        self.term.scroll_display(Scroll::Delta(0));
        self.frame = None;
        self.collect_events();
    }

    /// Parses output from before tern followed the terminal. The program
    /// asked its questions long ago, so they go unanswered now.
    pub fn replay(&mut self, history: &str) {
        self.feed(history);
        self.replies.clear();
    }

    /// The answers the emulator owes the program, such as the cursor
    /// position it asked for, in order.
    pub fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    /// The title the program set, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    /// Takes at least [`MIN_COLS`] columns, whatever `size` says.
    pub fn resize(&mut self, size: GridSize) {
        let size = size.drawable();
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.resize(size);
        self.frame = None;
    }

    /// The size of a cell on screen, which a program can ask for.
    pub fn set_cell_pixels(&mut self, width: u16, height: u16) {
        self.cell_pixels = (width, height);
    }

    pub fn set_palette(&mut self, palette: Palette) {
        if palette != self.palette {
            self.palette = palette;
            self.frame = None;
        }
    }

    pub fn key_modes(&self) -> KeyModes {
        KeyModes {
            app_cursor: self.mode().contains(TermMode::APP_CURSOR),
        }
    }

    pub fn mouse_modes(&self) -> MouseModes {
        let mode = self.mode();
        MouseModes {
            report: mode.intersects(TermMode::MOUSE_MODE),
            sgr: mode.contains(TermMode::SGR_MOUSE),
            alternate_scroll: mode.contains(TermMode::ALTERNATE_SCROLL),
        }
    }

    /// Whether a full-screen program, such as `vim` or `less`, has the
    /// alternate screen.
    pub fn alt_screen(&self) -> bool {
        self.mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.mode().contains(TermMode::BRACKETED_PASTE)
    }

    fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Scrolls the view `lines` lines into the history, or back down when
    /// negative.
    pub fn scroll(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        let before = self.term.grid().display_offset();
        self.term.scroll_display(Scroll::Delta(lines));
        if self.term.grid().display_offset() != before {
            self.frame = None;
        }
    }

    /// Shows the live screen again, as typing does.
    pub fn scroll_to_bottom(&mut self) {
        if self.term.grid().display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
            self.frame = None;
        }
    }

    /// Starts a selection at the 0-based visible `col` and `row`, on the
    /// cell's right half when `right_half`.
    pub fn start_selection(
        &mut self,
        col: usize,
        row: usize,
        kind: SelectionKind,
        right_half: bool,
    ) {
        let kind = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
        };
        let point = self.point(col, row);
        self.term.selection = Some(Selection::new(kind, point, side(right_half)));
        self.frame = None;
    }

    /// Moves the end of the selection the user drags.
    pub fn update_selection(&mut self, col: usize, row: usize, right_half: bool) {
        let point = self.point(col, row);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side(right_half));
            self.frame = None;
        }
    }

    /// Selects everything, the history included.
    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        self.term.selection = Some(selection);
        self.frame = None;
    }

    pub fn clear_selection(&mut self) {
        if self.term.selection.take().is_some() {
            self.frame = None;
        }
    }

    /// The selected text, or `None` with nothing selected.
    pub fn selected_text(&self) -> Option<String> {
        self.term
            .selection
            .as_ref()
            .filter(|selection| !selection.is_empty())?;
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Finds `query` in the history and on screen, ignoring case, and
    /// selects a match, scrolling the view to it. `step` 0 selects the
    /// match nearest the bottom, as a search starts from the latest output;
    /// -1 and 1 select the one above or below the match selected now, going
    /// round at either end. Returns the selected match's index among the
    /// matches, top to bottom, and how many there are. With none, the
    /// selection stays as it was.
    pub fn find(&mut self, query: &str, step: isize) -> (Option<usize>, usize) {
        let found = self.find_all(query);
        let total = found.len();
        if total == 0 {
            return (None, 0);
        }
        let current = self
            .term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&self.term))
            .and_then(|range| found.iter().position(|found| *found.start() == range.start));
        let index = match current {
            Some(current) if step != 0 => {
                (current as isize + step).rem_euclid(total as isize) as usize
            }
            None if step > 0 => 0,
            _ => total - 1,
        };
        let found = &found[index];
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        self.term.selection = Some(selection);
        self.term.scroll_to_point(*found.start());
        self.frame = None;
        (Some(index), total)
    }

    /// Where `query` occurs, top to bottom.
    fn find_all(&self, query: &str) -> Vec<Match> {
        if query.is_empty() {
            return Vec::new();
        }
        let Ok(mut regex) = RegexSearch::new(&format!("(?i){}", escape(query))) else {
            return Vec::new();
        };
        let grid = self.term.grid();
        let start = Point::new(grid.topmost_line(), Column(0));
        let end = Point::new(grid.bottommost_line(), grid.last_column());
        RegexIter::new(start, end, Direction::Right, &self.term, &mut regex).collect()
    }

    /// What the terminal shows now. It is made again only after a change.
    pub fn frame(&mut self) -> Arc<Frame> {
        if let Some(frame) = &self.frame {
            return frame.clone();
        }
        let frame = Arc::new(self.build_frame());
        self.frame = Some(frame.clone());
        frame
    }

    fn point(&self, col: usize, row: usize) -> Point {
        let offset = self.term.grid().display_offset();
        let col = col.min(usize::from(self.size.cols).saturating_sub(1));
        let row = row.min(usize::from(self.size.rows).saturating_sub(1));
        Point::new(Line(row as i32 - offset as i32), Column(col))
    }

    fn collect_events(&mut self) {
        let events = std::mem::take(&mut *self.events.0.borrow_mut());
        for event in events {
            match event {
                Event::PtyWrite(text) => self.replies.push(text),
                Event::ColorRequest(index, format) => {
                    let [r, g, b] = self.color_at(index);
                    self.replies.push(format(AnsiRgb { r, g, b }));
                }
                Event::TextAreaSizeRequest(format) => {
                    self.replies.push(format(WindowSize {
                        num_lines: self.size.rows,
                        num_cols: self.size.cols,
                        cell_width: self.cell_pixels.0,
                        cell_height: self.cell_pixels.1,
                    }));
                }
                Event::Title(title) => self.title = Some(title),
                Event::ResetTitle => self.title = None,
                _ => {}
            }
        }
    }

    /// The color at `index` of the emulator's table: a program's own
    /// choice, else the palette's.
    fn color_at(&self, index: usize) -> Rgb {
        if let Some(color) = self.term.colors()[index] {
            return [color.r, color.g, color.b];
        }
        let palette = &self.palette;
        match index {
            0..=15 => palette.ansi[index],
            16..=255 => xterm_256(index as u8),
            256 => palette.foreground,
            257 => palette.background,
            258 => palette.cursor,
            // The dim colors.
            259..=266 => dim(palette.ansi[index - 259], palette.background),
            267 => palette.foreground,
            268 => dim(palette.foreground, palette.background),
            _ => palette.foreground,
        }
    }

    fn resolve(&self, color: AnsiColor) -> Rgb {
        match color {
            AnsiColor::Spec(rgb) => [rgb.r, rgb.g, rgb.b],
            AnsiColor::Indexed(index) => self.color_at(usize::from(index)),
            AnsiColor::Named(named) => self.color_at(named as usize),
        }
    }

    fn build_frame(&self) -> Frame {
        let grid = self.term.grid();
        let offset = grid.display_offset();
        let selection = self
            .term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(&self.term));
        let background = self.color_at(NamedColor::Background as usize);
        let mut rows: Vec<Vec<Span>> = vec![Vec::new(); usize::from(self.size.rows)];
        for indexed in grid.display_iter() {
            let cell = indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let Ok(row) = usize::try_from(indexed.point.line.0 + offset as i32) else {
                continue;
            };
            let Some(spans) = rows.get_mut(row) else {
                continue;
            };
            let col = indexed.point.column.0 as u16;
            let selected = selection.is_some_and(|range| range.contains(indexed.point));
            let (mut fg, mut bg) = (self.resolve(cell.fg), self.resolve(cell.bg));
            if cell.flags.contains(Flags::INVERSE) {
                (fg, bg) = (bg, fg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg, bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            let bg = (bg != background).then_some(bg);
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            let blank = cell.c == ' ' || cell.c == '\0' || cell.flags.contains(Flags::HIDDEN);
            if blank && bg.is_none() && !selected && !underline && !strike {
                continue;
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let mut text = String::new();
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            if let Some(marks) = cell.zerowidth() {
                text.extend(marks);
            }
            let span = Span {
                col,
                cells: if wide { 2 } else { 1 },
                text,
                fg,
                bg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline,
                strike,
                selected,
            };
            // A wide character stands alone, so it sits on its own columns
            // whatever width the font draws it at.
            if let Some(last) = spans.last_mut()
                && !wide
                && last.cells == last.text.chars().count() as u16
                && last.col + last.cells == col
                && same_style(last, &span)
            {
                last.text.push_str(&span.text);
                last.cells += 1;
                continue;
            }
            spans.push(span);
        }
        let cursor = self.cursor(offset);
        Frame {
            size: self.size,
            rows,
            cursor,
            scrolled: offset > 0,
        }
    }

    /// The cursor, on the first column of the character it is in.
    ///
    /// `Term::renderable_content` finds it too, but panics when a program
    /// deleted the first half of a wide character from the first column and
    /// left the cursor on the other half.
    fn cursor(&self, offset: usize) -> Option<Cursor> {
        if !self.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let shape = match self.term.cursor_style().shape {
            AnsiCursorShape::Block => CursorShape::Block,
            AnsiCursorShape::Underline => CursorShape::Underline,
            AnsiCursorShape::Beam => CursorShape::Beam,
            AnsiCursorShape::HollowBlock => CursorShape::HollowBlock,
            AnsiCursorShape::Hidden => return None,
        };
        let grid = self.term.grid();
        let mut point = grid.cursor.point;
        if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) {
            point.column.0 = point.column.0.saturating_sub(1);
        }
        let row = usize::try_from(point.line.0 + offset as i32).ok()?;
        if row >= usize::from(self.size.rows) {
            return None;
        }
        let cell = &grid[point];
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let mut fg = self.resolve(cell.fg);
        if cell.flags.contains(Flags::INVERSE) {
            fg = self.resolve(cell.bg);
        }
        Some(Cursor {
            col: point.column.0 as u16,
            row: row as u16,
            shape,
            cells: if wide { 2 } else { 1 },
            text: match cell.c {
                ' ' | '\0' => String::new(),
                c => c.to_string(),
            },
            fg,
        })
    }
}

fn new_term(size: GridSize, lines: usize, events: Listener) -> Term<Listener> {
    Term::new(config(lines), &size, events)
}

fn config(lines: usize) -> Config {
    Config {
        scrolling_history: lines,
        ..Config::default()
    }
}

fn side(right_half: bool) -> Side {
    if right_half { Side::Right } else { Side::Left }
}

fn same_style(a: &Span, b: &Span) -> bool {
    a.fg == b.fg
        && a.bg == b.bg
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.strike == b.strike
        && a.selected == b.selected
}

/// A color two thirds of the way from `background` to `color`, as faint
/// text is drawn.
fn dim(color: Rgb, background: Rgb) -> Rgb {
    let mix = |fg: u8, bg: u8| ((u16::from(fg) * 2 + u16::from(bg)) / 3) as u8;
    [
        mix(color[0], background[0]),
        mix(color[1], background[1]),
        mix(color[2], background[2]),
    ]
}

/// xterm's 6x6x6 color cube and gray ramp, colors 16 to 255.
fn xterm_256(index: u8) -> Rgb {
    if index >= 232 {
        let level = 8 + (index - 232) * 10;
        return [level; 3];
    }
    let cube = index.saturating_sub(16);
    let channel = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
    [channel(cube / 36), channel(cube / 6 % 6), channel(cube % 6)]
}

/// `text` as a pattern that matches it as written.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Palette {
        ansi: [
            [0, 0, 0],
            [200, 0, 0],
            [0, 200, 0],
            [200, 200, 0],
            [0, 0, 200],
            [200, 0, 200],
            [0, 200, 200],
            [200, 200, 200],
            [100, 100, 100],
            [255, 0, 0],
            [0, 255, 0],
            [255, 255, 0],
            [0, 0, 255],
            [255, 0, 255],
            [0, 255, 255],
            [255, 255, 255],
        ],
        foreground: [230, 230, 230],
        background: [10, 10, 10],
        cursor: [230, 230, 230],
    };

    fn emulator(cols: u16, rows: u16) -> Emulator {
        Emulator::new(GridSize { cols, rows }, PALETTE, 10_000)
    }

    fn row_text(frame: &Frame, row: usize) -> Vec<(u16, String)> {
        frame.rows[row]
            .iter()
            .map(|span| (span.col, span.text.clone()))
            .collect()
    }

    #[test]
    fn live_queries_are_answered_and_replayed_ones_are_not() {
        let mut screen = emulator(20, 5);
        // The cursor position report.
        screen.replay("ab\x1b[6n");
        assert!(screen.take_replies().is_empty());
        screen.feed("\x1b[6n");
        assert_eq!(screen.take_replies(), ["\x1b[1;3R"]);
        assert!(screen.take_replies().is_empty());
    }

    #[test]
    fn runs_of_one_style_are_drawn_together_and_blanks_left_out() {
        let mut screen = emulator(20, 3);
        screen.feed("ab \x1b[31mred\x1b[0m  x\r\n\x1b[1mB");
        let frame = screen.frame();
        assert_eq!(
            row_text(&frame, 0),
            [(0, "ab".into()), (3, "red".into()), (8, "x".into())]
        );
        assert_eq!(frame.rows[0][1].fg, PALETTE.ansi[1]);
        assert_eq!(frame.rows[0][0].fg, PALETTE.foreground);
        assert!(frame.rows[1][0].bold);
        assert!(frame.rows[2].is_empty());
        let cursor = frame.cursor.clone().unwrap();
        assert_eq!((cursor.col, cursor.row), (1, 1));
    }

    #[test]
    fn colors_come_from_the_palette_unless_the_program_sets_them() {
        let mut screen = emulator(20, 2);
        screen.feed("\x1b[48;2;1;2;3m \x1b[0m\x1b[38;5;196mx\x1b[0m\x1b[2;37md\x1b[0m\x1b[7mi");
        let frame = screen.frame();
        let spans = &frame.rows[0];
        // A colored blank still draws its background.
        assert_eq!(spans[0].bg, Some([1, 2, 3]));
        assert_eq!(spans[1].fg, [255, 0, 0]);
        assert_eq!(spans[2].fg, dim(PALETTE.ansi[7], PALETTE.background));
        // Inverse swaps the colors.
        assert_eq!(spans[3].fg, PALETTE.background);
        assert_eq!(spans[3].bg, Some(PALETTE.foreground));
        // A program's own color for a palette entry wins.
        screen.feed("\x1b[0m\x1b]4;1;rgb:12/34/56\x07\x1b[31mr");
        let frame = screen.frame();
        assert_eq!(frame.rows[0].last().unwrap().fg, [0x12, 0x34, 0x56]);
    }

    #[test]
    fn a_wide_character_stands_on_its_own_columns() {
        let mut screen = emulator(20, 2);
        screen.feed("a한b");
        let frame = screen.frame();
        let spans: Vec<_> = frame.rows[0]
            .iter()
            .map(|span| (span.col, span.cells, span.text.as_str()))
            .collect();
        assert_eq!(spans, [(0, 1, "a"), (1, 2, "한"), (3, 1, "b")]);
    }

    /// In one column the emulator wrapped a wide character without end.
    #[test]
    fn a_terminal_squeezed_to_one_column_still_holds_wide_characters() {
        let mut terminal = emulator(20, 3);
        terminal.feed("한글 🙂");
        terminal.resize(GridSize { cols: 1, rows: 3 });
        terminal.feed("한글 🙂");
        assert_eq!(terminal.size().cols, 2);
        terminal.resize(GridSize { cols: 20, rows: 3 });
        assert!(
            terminal
                .frame()
                .rows
                .iter()
                .flatten()
                .any(|span| span.text == "한")
        );
        assert_eq!(emulator(1, 0).size(), GridSize { cols: 2, rows: 1 });
    }

    #[test]
    fn the_cursor_stays_on_the_screen_when_half_a_wide_character_is_deleted() {
        let mut terminal = emulator(20, 2);
        // Deleting two cells from the first takes "a" and half of "가".
        terminal.feed("a가\x1b[H\x1b[2P");
        let cursor = terminal.frame().cursor.clone().unwrap();
        assert_eq!((cursor.col, cursor.row), (0, 0));
    }

    #[test]
    fn output_below_fixed_lines_keeps_a_scrolled_view_in_the_history() {
        let mut terminal = emulator(20, 4);
        terminal.feed("1\r\n2\r\n3\r\n4\r\n5\r\n");
        terminal.scroll(100);
        terminal.feed("\x1b[2;4r\x1b[4;1H\n\n\n\n");
        let frame = terminal.frame();
        assert_eq!(frame.rows.len(), 4);
        assert!(frame.scrolled);
    }

    #[test]
    fn the_frame_is_made_again_only_after_a_change() {
        let mut screen = emulator(10, 2);
        screen.feed("x");
        let first = screen.frame();
        assert!(Arc::ptr_eq(&first, &screen.frame()));
        screen.feed("y");
        assert!(!Arc::ptr_eq(&first, &screen.frame()));
    }

    #[test]
    fn scrolling_shows_the_history_until_typing_returns() {
        let mut screen = emulator(10, 2);
        screen.feed("1\r\n2\r\n3\r\n4");
        assert_eq!(row_text(&screen.frame(), 0), [(0, "3".into())]);
        screen.scroll(2);
        let frame = screen.frame();
        assert!(frame.scrolled);
        assert_eq!(row_text(&frame, 0), [(0, "1".into())]);
        assert!(frame.cursor.is_none());
        screen.scroll_to_bottom();
        assert!(!screen.frame().scrolled);
    }

    #[test]
    fn selections_copy_text_across_lines() {
        let mut screen = emulator(10, 3);
        screen.feed("hello\r\nworld");
        screen.start_selection(1, 0, SelectionKind::Simple, false);
        screen.update_selection(2, 1, true);
        assert_eq!(screen.selected_text().as_deref(), Some("ello\nwor"));
        assert!(screen.frame().rows[0][1].selected);
        screen.start_selection(1, 1, SelectionKind::Word, false);
        assert_eq!(screen.selected_text().as_deref(), Some("world"));
        screen.clear_selection();
        assert_eq!(screen.selected_text(), None);
    }

    #[test]
    fn as_many_lines_are_kept_as_it_was_made_with_also_after_it_starts_over() {
        let mut screen = Emulator::new(GridSize { cols: 10, rows: 2 }, PALETTE, 1_000);
        let output: String = (1..=1_500).map(|line| format!("{line}\r\n")).collect();
        for _ in 0..2 {
            screen.feed(&output);
            screen.scroll(5_000);
            // The screen has the last line and an empty one.
            assert_eq!(row_text(&screen.frame(), 0), [(0, "500".into())]);
            screen.reset();
        }
    }

    #[test]
    fn fewer_lines_leave_the_last_ones_and_more_leave_all() {
        let output: String = (1..=1_500).map(|line| format!("{line}\r\n")).collect();
        // Over a program that takes the whole screen, the history is beside it.
        for (enter, leave) in [("", ""), ("\x1b[?1049h", "\x1b[?1049l")] {
            for (lines, first) in [(1_000, "500"), (2_000, "1")] {
                let mut screen = Emulator::new(GridSize { cols: 10, rows: 2 }, PALETTE, 1_600);
                screen.feed(&output);
                screen.select_all();
                screen.feed(enter);
                screen.keep_lines(lines);
                screen.feed(leave);
                screen.select_all();
                let all = screen.selected_text().unwrap();
                assert_eq!(all.lines().next(), Some(first), "{lines} {enter:?}");
                assert_eq!(all.trim_end().lines().last(), Some("1500"));
            }
        }
    }

    #[test]
    fn a_snapshot_starts_the_screen_over() {
        let mut screen = emulator(10, 2);
        screen.feed("\x1b[?1hold");
        assert!(screen.key_modes().app_cursor);
        screen.reset();
        screen.replay("new");
        assert!(!screen.key_modes().app_cursor);
        assert_eq!(row_text(&screen.frame(), 0), [(0, "new".into())]);
    }

    #[test]
    fn find_starts_at_the_latest_match_and_steps_round() {
        let mut emulator = emulator(20, 3);
        // More lines than the screen, so the first match is in the history.
        emulator.feed("Alpha one\r\nbeta\r\ngamma\r\nalpha two\r\nlast");
        assert_eq!(emulator.find("ALPHA", 0), (Some(1), 2));
        assert_eq!(emulator.selected_text().as_deref(), Some("alpha"));
        assert_eq!(emulator.find("alpha", -1), (Some(0), 2));
        assert_eq!(emulator.selected_text().as_deref(), Some("Alpha"));
        // The view scrolled up to the match in the history.
        assert!(emulator.frame().scrolled);
        assert_eq!(emulator.find("alpha", -1), (Some(1), 2));
        assert_eq!(emulator.find("alpha", 1), (Some(0), 2));
    }

    #[test]
    fn find_takes_the_query_as_written() {
        let mut emulator = emulator(20, 3);
        emulator.feed("a.b axb (x)");
        assert_eq!(emulator.find("a.b", 0), (Some(0), 1));
        assert_eq!(emulator.find("(x)", 0), (Some(0), 1));
        assert_eq!(emulator.find("nowhere", 0), (None, 0));
        assert_eq!(emulator.find("", 0), (None, 0));
    }
}
