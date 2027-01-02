//! One terminal's screen: the grid the emulator keeps, drawn cell by cell in
//! the theme's monospaced font, with the keyboard, the mouse and the input
//! method going to the shell the server runs.
//!
//! Only the visible rows are drawn, and the emulator makes them again only
//! after a change, so a program that prints fast costs one frame a batch.
//! Cmd-F finds text in the screen and the history, with the bar the Changes
//! tab finds with.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::limits::TERMINAL_LINES;
use tern_protocol::terminal::{
    AttachEvent, AttachInput, ClearInput, ResizeInput, SessionSnapshot, SessionStatus, WriteInput,
};
use tern_terminal::grid::{self, GridSize};
use tern_terminal::keys::{self, Mods, MouseButton as TermButton};
use tern_terminal::{CursorShape, Emulator, Frame, Palette, SelectionKind};

use crate::ClearTerminal;
use tern_backend::Backend;
use tern_ui::find_bar;
use tern_ui::look::{self, Lucide};
use tern_ui::shortcut::PRIMARY_IS_CONTROL;

gpui_kit::actions!(
    terminal,
    [
        /// Copies the terminal's selection.
        TerminalCopy,
        /// Types the clipboard's text into the terminal.
        TerminalPaste,
        /// Sends Ctrl+C to the shell.
        TerminalInterrupt,
        /// Selects the terminal's screen and history.
        TerminalSelectAll,
        /// Finds text in the terminal's screen and history.
        TerminalFind,
        /// Sends Tab to the shell, in place of moving focus.
        TerminalTab,
        /// Sends Shift-Tab to the shell, in place of moving focus back.
        TerminalBackTab,
    ]
);

/// The key context of a focused terminal.
pub const CONTEXT: &str = "Terminal";
/// The key context of a terminal's find bar.
pub const FIND_CONTEXT: &str = "TerminalFind";

const FIND_KEY: &str = if PRIMARY_IS_CONTROL {
    "ctrl-shift-f"
} else {
    "cmd-f"
};

/// Room around the grid, in pixels.
const PADDING: f32 = 8.;
/// A row's height, as a multiple of the font size.
const LINE_HEIGHT: f32 = 1.25;

/// Binds the editing keys a terminal keeps for itself. They are not tern's
/// commands, as a text field's are not, so the keyboard settings leave them.
pub fn init(cx: &mut App) {
    let [copy, paste, select_all] = if PRIMARY_IS_CONTROL {
        ["ctrl-shift-c", "ctrl-shift-v", "ctrl-shift-a"]
    } else {
        ["cmd-c", "cmd-v", "cmd-a"]
    };
    if PRIMARY_IS_CONTROL {
        // Keep the shell's interrupt ahead of the root's Copy action.
        cx.bind_keys([KeyBinding::new("ctrl-c", TerminalInterrupt, Some(CONTEXT))]);
    }
    cx.bind_keys([
        KeyBinding::new(copy, TerminalCopy, Some(CONTEXT)),
        KeyBinding::new(paste, TerminalPaste, Some(CONTEXT)),
        KeyBinding::new(select_all, TerminalSelectAll, Some(CONTEXT)),
        KeyBinding::new(FIND_KEY, TerminalFind, Some(CONTEXT)),
        KeyBinding::new(FIND_KEY, TerminalFind, Some(FIND_CONTEXT)),
        // The window binds Tab to move focus; a shell completes with it.
        KeyBinding::new("tab", TerminalTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", TerminalBackTab, Some(CONTEXT)),
    ]);
}

/// The terminal's colors in the theme on screen: the 16 from `tern.json`,
/// on the page's own colors.
pub fn palette(cx: &App) -> Palette {
    let theme = cx.theme();
    Palette {
        ansi: tern_ui::theme::terminal_ansi(cx),
        foreground: to_rgb(theme.foreground),
        background: to_rgb(theme.background),
        cursor: to_rgb(theme.caret),
    }
}

fn to_rgb(color: Hsla) -> [u8; 3] {
    let color = color.to_rgb();
    [color.r, color.g, color.b].map(|channel| (channel * 255.0).round() as u8)
}

fn to_hsla([r, g, b]: [u8; 3]) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

/// What the workspace hears from a terminal.
pub enum TerminalEvent {
    /// The shell ended, so its tab goes.
    Exited,
    /// A command started in the shell, or the last one ended, as the server
    /// sees the shell's processes.
    CommandRunning(bool),
}

impl EventEmitter<TerminalEvent> for TerminalView {}

#[derive(Debug, Clone, PartialEq)]
enum Status {
    /// Waiting for the server's first snapshot.
    Starting,
    Running,
    /// The shell could not start, or the server refused the terminal.
    Failed(SharedString),
    /// The shell could not start because the project's folder is not there.
    FolderMissing,
}

/// Where the grid was last drawn.
#[derive(Debug, Clone, Copy)]
struct Layout {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
}

pub struct TerminalView {
    thread: ThreadId,
    id: String,
    cwd: String,
    worktree: Option<String>,
    backend: Backend,
    emulator: Emulator,
    /// Whether it knows how many lines to keep, which it then does for good.
    knows_lines: bool,
    focus: FocusHandle,
    status: Status,
    /// Whether tern follows the terminal on the server yet. It does once
    /// the view knows its size, so the shell starts at that size.
    attached: bool,
    /// The grid that fits the view, as the server was last told. The PTY can
    /// be smaller, while someone else has the terminal open in less space.
    fitted: Option<GridSize>,
    /// Whether the server says what size the PTY has. The screen then keeps
    /// that size, since what the shell prints is laid out for it.
    sized_by_server: bool,
    layout: Option<Layout>,
    /// Text the input method is composing, drawn at the cursor until it is
    /// typed.
    marked: Option<String>,
    /// Whether a drag selects text now.
    selecting: bool,
    /// Wheel movement short of a whole line, kept for the next turn.
    scroll_rest: f32,
    /// The provider instance whose environment the shell starts with.
    provider_instance: Option<String>,
    /// A command typed once the shell first shows, as upstream's sign-in
    /// terminal types the login command.
    typed_on_start: Option<String>,
    /// Whether the server last said a command runs in the shell.
    command_running: bool,
    /// Find in the screen and the history, while its bar is open.
    find: Option<Find>,
    /// Asks where the project's folder is now, while it is not at `cwd`.
    change_folder: Option<ChangeFolder>,
}

/// What the button that changes the project's folder does.
pub type ChangeFolder = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Find in the terminal: the query, the match selected and how many there
/// are.
struct Find {
    input: Entity<InputState>,
    _input_events: Subscription,
    /// The query the matches are for.
    query: String,
    selected: Option<usize>,
    total: usize,
}

impl TerminalView {
    /// Keeps `lines` lines above its screen ([`TERMINAL_LINES`]). `None` while the server
    /// has not said how many: the view then keeps the most there can be, so that none is
    /// lost until [`Self::keep_lines`].
    pub fn new(
        thread: ThreadId,
        id: String,
        cwd: String,
        worktree: Option<String>,
        backend: Backend,
        lines: Option<u32>,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = palette(cx);
        let most = lines.unwrap_or(*TERMINAL_LINES.range.end());
        Self {
            thread,
            id,
            cwd,
            worktree,
            backend,
            emulator: Emulator::new(GridSize { cols: 80, rows: 24 }, palette, most as usize),
            knows_lines: lines.is_some(),
            focus: cx.focus_handle(),
            status: Status::Starting,
            attached: false,
            fitted: None,
            sized_by_server: false,
            layout: None,
            marked: None,
            selecting: false,
            scroll_rest: 0.,
            provider_instance: None,
            typed_on_start: None,
            command_running: false,
            find: None,
            change_folder: None,
        }
    }

    /// Takes in how many lines terminals keep. One that knew already stays as it is, so
    /// that a terminal keeps as many as were set when it was opened.
    pub fn keep_lines(&mut self, lines: u32, cx: &mut Context<Self>) {
        if !self.knows_lines {
            self.knows_lines = true;
            self.emulator.keep_lines(lines as usize);
            cx.notify();
        }
    }

    /// Opens find over the terminal, or brings the open one forward with
    /// its query selected, as Cmd-F does.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let placeholder = crate::text::t(cx).find_in_terminal;
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                // The field reports a change for keys that leave the text as
                // it was, such as Return, and those keep the match selected.
                InputEvent::Change => {
                    let changed = this.find.as_ref().is_some_and(|find| {
                        find.input.read(cx).value().as_ref() != find.query.as_str()
                    });
                    if changed {
                        this.find_step(0, cx);
                    }
                }
                // Return looks up into older output, as terminals search.
                InputEvent::PressEnter { shift, .. } => {
                    this.find_step(if *shift { 1 } else { -1 }, cx)
                }
                _ => {}
            });
            self.find = Some(Find {
                input,
                _input_events: events,
                query: String::new(),
                selected: None,
                total: 0,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    /// Finds the query again and selects a match: `step` 0 the latest, -1
    /// and 1 the one above or below.
    fn find_step(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.query = find.input.read(cx).value().to_string();
        (find.selected, find.total) = self.emulator.find(&find.query, step);
        cx.notify();
    }

    /// Says the open find's placeholder in the language the window shows now.
    fn relocalize_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let placeholder = crate::text::t(cx).find_in_terminal;
        if find.input.read(cx).presentation().placeholder().as_ref() != placeholder {
            find.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// Closes find and gives the keys back to the shell.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Starts the shell with `instance`'s environment, and types `command`
    /// into it once it shows.
    pub fn run_for_provider(mut self, instance: String, command: String) -> Self {
        self.provider_instance = Some(instance);
        self.typed_on_start = Some(command);
        self
    }

    /// Types `command` and presses Return, now if the shell shows, or
    /// once it first does.
    pub fn type_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let input = format!("{command}\r");
        match self.status {
            Status::Running if self.attached => self.write(&input, cx),
            Status::Failed(_) | Status::FolderMissing => {}
            _ => self.typed_on_start = Some(input),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Takes an item of the terminal's stream.
    pub fn receive(&mut self, event: AttachEvent, cx: &mut Context<Self>) {
        match event {
            AttachEvent::Snapshot { snapshot } | AttachEvent::Restarted { snapshot } => {
                self.start_over(snapshot, cx);
                if let Some(command) = self.typed_on_start.take() {
                    self.write(&command, cx);
                }
            }
            AttachEvent::Output { data } => {
                self.emulator.feed(&data);
                self.send_replies();
            }
            AttachEvent::Exited { .. } | AttachEvent::Closed => cx.emit(TerminalEvent::Exited),
            AttachEvent::Error { message } => self.status = Status::Failed(message.into()),
            AttachEvent::Cleared => self.emulator.reset(),
            AttachEvent::Activity {
                has_running_subprocess,
                cols,
                rows,
                ..
            } => {
                // The PTY takes the smallest size of everyone who has it open.
                self.follow_pty_size(cols, rows);
                if self.command_running != has_running_subprocess {
                    self.command_running = has_running_subprocess;
                    cx.emit(TerminalEvent::CommandRunning(has_running_subprocess));
                }
            }
            AttachEvent::Other => return,
        }
        cx.notify();
    }

    /// Takes in that the shell could not start because the terminal's folder,
    /// the project's, is not there. `change` is for the button that says so.
    pub fn folder_missing(&mut self, change: ChangeFolder, cx: &mut Context<Self>) {
        self.status = Status::FolderMissing;
        self.change_folder = Some(change);
        cx.notify();
    }

    /// Takes in that the terminal starts in `folder`, where its project may be
    /// now. A shell that did not find the one before starts there.
    pub fn follow_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.cwd == folder {
            return;
        }
        self.cwd = folder.to_owned();
        if self.status == Status::FolderMissing {
            tern_terminal::server::let_go(&self.backend, self.thread.clone(), self.id.clone());
            self.status = Status::Starting;
            self.change_folder = None;
            // The next frame knows the size and attaches it.
            self.attached = false;
            cx.notify();
        }
    }

    /// Shows a snapshot: the screen starts over from the server's history.
    fn start_over(&mut self, snapshot: SessionSnapshot, cx: &mut Context<Self>) {
        self.emulator.reset();
        self.sized_by_server = false;
        self.follow_pty_size(snapshot.cols, snapshot.rows);
        // A size told before the server had the terminal is lost, so the next
        // layout tells it again.
        if self.fitted != Some(self.emulator.size()) {
            self.fitted = None;
        }
        self.emulator.replay(&snapshot.history);
        self.status = match snapshot.status {
            SessionStatus::Error => Status::Failed(
                snapshot
                    .error
                    .unwrap_or_else(|| crate::text::t(cx).terminal_failed.to_owned())
                    .into(),
            ),
            SessionStatus::Exited => {
                cx.emit(TerminalEvent::Exited);
                Status::Running
            }
            _ => Status::Running,
        };
    }

    /// Gives the screen the size the server says the PTY has, if it says one.
    fn follow_pty_size(&mut self, cols: Option<u16>, rows: Option<u16>) {
        if let (Some(cols), Some(rows)) = (cols, rows) {
            self.sized_by_server = true;
            self.emulator.resize(GridSize { cols, rows });
        }
    }

    /// Sends what the user typed or pasted, and brings the live screen back.
    fn write(&mut self, data: &str, cx: &mut Context<Self>) {
        if data.is_empty() || !self.attached {
            return;
        }
        self.emulator.scroll_to_bottom();
        self.emulator.clear_selection();
        for chunk in keys::chunk_write(data) {
            tern_terminal::server::write(
                &self.backend,
                WriteInput {
                    thread_id: self.thread.clone(),
                    terminal_id: self.id.clone(),
                    data: chunk.to_owned(),
                    reply: None,
                },
            );
        }
        cx.notify();
    }

    /// Answers what the program asked the emulator, such as where the
    /// cursor is.
    fn send_replies(&mut self) {
        for reply in self.emulator.take_replies() {
            tern_terminal::server::write(
                &self.backend,
                WriteInput {
                    thread_id: self.thread.clone(),
                    terminal_id: self.id.clone(),
                    data: reply,
                    reply: Some(true),
                },
            );
        }
    }

    /// Tells the server the grid that fits the space the terminal is drawn
    /// in, and follows the terminal once that is known.
    ///
    /// The screen changes size when the server says the PTY did. A screen
    /// wider than the PTY would not wrap where the shell expects, and the
    /// shell's next redraw would erase its own prompt.
    fn fit(&mut self, size: GridSize, layout: Layout) {
        self.layout = Some(layout);
        self.emulator.set_cell_pixels(
            f32::from(layout.cell.width).round() as u16,
            f32::from(layout.cell.height).round() as u16,
        );
        if !self.attached {
            self.attached = true;
            self.fitted = Some(size);
            self.emulator.resize(size);
            tern_terminal::server::attach(
                &self.backend,
                AttachInput {
                    thread_id: self.thread.clone(),
                    terminal_id: self.id.clone(),
                    cwd: self.cwd.clone(),
                    worktree_path: self.worktree.clone(),
                    cols: Some(size.cols),
                    rows: Some(size.rows),
                    resume: None,
                    max_history_bytes: None,
                    provider_instance_id: self.provider_instance.clone(),
                },
            );
            return;
        }
        if self.fitted != Some(size) {
            self.fitted = Some(size);
            if !self.sized_by_server {
                self.emulator.resize(size);
            }
            tern_terminal::server::resize(
                &self.backend,
                ResizeInput {
                    thread_id: self.thread.clone(),
                    terminal_id: self.id.clone(),
                    cols: size.cols,
                    rows: size.rows,
                },
            );
        }
    }

    /// The cell under a point in the window, and whether the point is on
    /// its right half.
    fn cell_at(&self, position: Point<Pixels>) -> Option<(usize, usize, bool)> {
        let layout = self.layout?;
        let x = f32::from(position.x - layout.origin.x);
        let y = f32::from(position.y - layout.origin.y);
        let (width, height) = (f32::from(layout.cell.width), f32::from(layout.cell.height));
        let (col, row) = grid::cell_at(x, y, width, height, self.emulator.size());
        let right_half = x - col as f32 * width > width / 2.;
        Some((col, row, right_half))
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let mods = Mods {
            control: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
            platform: modifiers.platform,
        };
        // Shift-Page Up and Down page through the history, as in other
        // terminals, unless a full-screen program has the screen.
        if mods.shift && !mods.control && !mods.alt && !mods.platform && !self.emulator.alt_screen()
        {
            let page = i32::from(self.emulator.size().rows.saturating_sub(1).max(1));
            let lines = match keystroke.key.as_str() {
                "pageup" => page,
                "pagedown" => -page,
                _ => 0,
            };
            if lines != 0 {
                self.emulator.scroll(lines);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if let Some(sequence) = keys::encode_key(&keystroke.key, mods, self.emulator.key_modes()) {
            self.write(&sequence, cx);
            cx.stop_propagation();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let Some((col, row, right_half)) = self.cell_at(event.position) else {
            return;
        };
        let modes = self.emulator.mouse_modes();
        // Shift lets the user select in a program that reads the mouse.
        if modes.report && !event.modifiers.shift {
            if let Some(button) = term_button(event.button)
                && let Some(report) =
                    keys::encode_mouse(button, true, col, row, mods(event.modifiers), modes.sgr)
            {
                self.write(&report, cx);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let kind = match event.click_count {
            2 => SelectionKind::Word,
            count if count >= 3 => SelectionKind::Line,
            _ => SelectionKind::Simple,
        };
        self.emulator.start_selection(col, row, kind, right_half);
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        if let Some((col, row, right_half)) = self.cell_at(event.position) {
            self.emulator.update_selection(col, row, right_half);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.selecting = false;
            // A click without a drag selects nothing.
            if self.emulator.selected_text().is_none() {
                self.emulator.clear_selection();
                cx.notify();
            }
            return;
        }
        let modes = self.emulator.mouse_modes();
        if modes.report
            && !event.modifiers.shift
            && let Some((col, row, _)) = self.cell_at(event.position)
            && let Some(button) = term_button(event.button)
            && let Some(report) =
                keys::encode_mouse(button, false, col, row, mods(event.modifiers), modes.sgr)
        {
            self.write(&report, cx);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout else {
            return;
        };
        let line_height = layout.cell.height;
        self.scroll_rest +=
            f32::from(event.delta.pixel_delta(line_height).y) / f32::from(line_height);
        let lines = self.scroll_rest.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_rest -= lines as f32;
        let (col, row, _) = self.cell_at(event.position).unwrap_or((0, 0, false));
        let sequence = keys::encode_wheel(
            lines,
            col,
            row,
            self.emulator.alt_screen(),
            self.emulator.mouse_modes(),
            self.emulator.key_modes(),
        );
        match sequence {
            Some(sequence) => {
                if self.attached {
                    // The program scrolls; the live screen stays.
                    for chunk in keys::chunk_write(&sequence) {
                        tern_terminal::server::write(
                            &self.backend,
                            WriteInput {
                                thread_id: self.thread.clone(),
                                terminal_id: self.id.clone(),
                                data: chunk.to_owned(),
                                reply: None,
                            },
                        );
                    }
                }
            }
            None => self.emulator.scroll(lines),
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Empties the screen and history on the server, which every viewer
    /// follows with an empty screen, then sends Ctrl-L after it so the shell
    /// draws its prompt, and what was typed on it, at the top again.
    fn clear(&mut self, _: &ClearTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if !self.attached {
            return;
        }
        tern_terminal::server::clear(
            &self.backend,
            ClearInput {
                thread_id: self.thread.clone(),
                terminal_id: self.id.clone(),
            },
        );
        self.write("\x0c", cx);
    }

    fn copy(&mut self, _: &TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.emulator.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let data = keys::encode_paste(&text, self.emulator.bracketed_paste());
        self.write(&data, cx);
    }

    fn send_tab(&mut self, back: bool, cx: &mut Context<Self>) {
        let mods = Mods {
            shift: back,
            ..Mods::default()
        };
        if let Some(sequence) = keys::encode_key("tab", mods, self.emulator.key_modes()) {
            self.write(&sequence, cx);
        }
    }

    fn select_all(&mut self, _: &TerminalSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator.select_all();
        cx.notify();
    }

    /// Where the cursor is drawn in the window, for the input method's
    /// candidate list.
    fn cursor_bounds(&mut self) -> Option<Bounds<Pixels>> {
        let layout = self.layout?;
        let cursor = self.emulator.frame().cursor.clone()?;
        Some(Bounds::new(
            point(
                layout.origin.x + layout.cell.width * f32::from(cursor.col),
                layout.origin.y + layout.cell.height * f32::from(cursor.row),
            ),
            layout.cell,
        ))
    }
}

fn mods(modifiers: Modifiers) -> Mods {
    Mods {
        control: modifiers.control,
        alt: modifiers.alt,
        shift: modifiers.shift,
        platform: modifiers.platform,
    }
}

fn term_button(button: MouseButton) -> Option<TermButton> {
    match button {
        MouseButton::Left => Some(TermButton::Left),
        MouseButton::Middle => Some(TermButton::Middle),
        MouseButton::Right => Some(TermButton::Right),
        _ => None,
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.marked.as_ref()?;
        let units: Vec<u16> = marked.encode_utf16().collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        *adjusted = Some(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .marked
            .as_ref()
            .map_or(0, |marked| marked.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|marked| 0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.write(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds()
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// The theme's colors the grid draws with besides the palette.
#[derive(Clone, Copy)]
struct Chrome {
    foreground: Hsla,
    background: Hsla,
    selection: Hsla,
    cursor: Hsla,
    font_size: Pixels,
}

/// What prepaint laid out for paint.
struct Prepared {
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PreparedCursor>,
    marked: Option<(Point<Pixels>, ShapedLine, Bounds<Pixels>)>,
    line_height: Pixels,
}

struct PreparedCursor {
    bounds: Bounds<Pixels>,
    shape: CursorShape,
    /// The character under a block cursor, in the background color.
    text: Option<(Point<Pixels>, ShapedLine)>,
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The appearance may have changed since the last frame.
        self.emulator.set_palette(palette(cx));
        self.relocalize_find(window, cx);
        let theme = cx.theme();
        let chrome = Chrome {
            foreground: theme.foreground,
            background: theme.background,
            selection: theme.selection,
            cursor: theme.caret,
            font_size: theme.mono_font_size,
        };
        let family = theme.mono_font_family.clone();
        let focused = self.focus.is_focused(window);
        let view = cx.entity();
        let focus = self.focus.clone();
        let marked = self.marked.clone();
        let failed = match &self.status {
            Status::Failed(message) => Some((message.clone(), None)),
            Status::FolderMissing => {
                let t = crate::text::t(cx);
                let button = self.change_folder.clone().map(|change| {
                    Button::new("change-folder")
                        .outline()
                        .xsmall()
                        .label(t.change_folder)
                        .on_click(move |event, window, cx| change(event, window, cx))
                });
                Some((t.folder_missing.into(), button))
            }
            Status::Starting | Status::Running => None,
        };
        let grid = canvas(
            {
                let view = view.clone();
                move |bounds, window, cx| {
                    prepaint(&view, bounds, &family, chrome, focused, marked, window, cx)
                }
            },
            move |bounds, prepared, window, cx| {
                paint(bounds, prepared, chrome, window, cx);
                window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
            },
        )
        .size_full();
        let find = self.find.as_ref().map(|find| {
            let (step, close) = (cx.weak_entity(), cx.weak_entity());
            div()
                .key_context(FIND_CONTEXT)
                .absolute()
                .top_2()
                .right_3()
                .child(find_bar::find_bar(
                    "terminal-find",
                    &find.input,
                    find.selected,
                    find.total,
                    move |delta, _, cx| {
                        let _ = step.update(cx, |this, cx| this.find_step(delta, cx));
                    },
                    move |window, cx| {
                        let _ = close.update(cx, |this, cx| this.close_find(window, cx));
                    },
                    cx,
                ))
        });
        let terminal = div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.background)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(|this, _: &TerminalInterrupt, _, cx| this.write("\x03", cx)))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|this, _: &TerminalTab, _, cx| this.send_tab(false, cx)))
            .on_action(cx.listener(|this, _: &TerminalBackTab, _, cx| this.send_tab(true, cx)))
            .child(grid)
            .children(failed.map(|(message, action)| {
                div().absolute().inset_0().bg(theme.background).child(
                    look::empty_state(
                        Lucide::SquareTerminal,
                        crate::text::t(cx).terminal_failed,
                        Some(message),
                        cx,
                    )
                    .children(action),
                )
            }));
        // The bar sits beside the grid, not in it, so its keys stay in the
        // bar and do not reach the shell.
        div()
            .size_full()
            .relative()
            .on_action(cx.listener(|this, _: &TerminalFind, window, cx| {
                this.open_find(window, cx);
            }))
            .child(terminal)
            .children(find)
    }
}

fn font(family: &SharedString, bold: bool, italic: bool) -> Font {
    Font {
        family: family.clone(),
        features: FontFeatures::disable_ligatures(),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn prepaint(
    view: &Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    family: &SharedString,
    chrome: Chrome,
    focused: bool,
    marked: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Prepared {
    let font_size = chrome.font_size;
    let text_system = window.text_system().clone();
    let regular = font(family, false, false);
    let font_id = text_system.resolve_font(&regular);
    let cell_width = text_system
        .advance(font_id, font_size, 'm')
        .map(|size| size.width)
        .unwrap_or(font_size * 0.6);
    let line_height = (font_size * LINE_HEIGHT).round();
    let origin = point(
        bounds.origin.x + px(PADDING),
        bounds.origin.y + px(PADDING / 2.),
    );
    let space = size(
        bounds.size.width - px(PADDING * 2.),
        bounds.size.height - px(PADDING),
    );
    let fit = grid::fit(
        f32::from(space.width),
        f32::from(space.height),
        f32::from(cell_width),
        f32::from(line_height),
    );
    let layout = Layout {
        origin,
        cell: size(cell_width, line_height),
    };
    let frame: std::sync::Arc<Frame> = view.update(cx, |view, _| {
        if let Some(grid) = fit {
            view.fit(grid, layout);
        }
        view.emulator.frame()
    });
    let at = |col: u16, row: u16| {
        point(
            origin.x + cell_width * f32::from(col),
            origin.y + line_height * f32::from(row),
        )
    };
    let mut backgrounds = Vec::new();
    let mut lines = Vec::new();
    for (row, spans) in frame.rows.iter().enumerate() {
        let row = row as u16;
        for span in spans {
            let position = at(span.col, row);
            let width = cell_width * f32::from(span.cells);
            let cell_bounds = Bounds::new(position, size(width, line_height));
            if let Some(bg) = span.bg {
                backgrounds.push((cell_bounds, to_hsla(bg)));
            }
            if span.selected {
                backgrounds.push((cell_bounds, chrome.selection));
            }
            if span.text.trim().is_empty() && !span.underline && !span.strike {
                continue;
            }
            let color = to_hsla(span.fg);
            let run = TextRun {
                len: span.text.len(),
                font: font(family, span.bold, span.italic),
                color,
                background_color: None,
                underline: span.underline.then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: false,
                }),
                strikethrough: span.strike.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
            };
            // Each glyph takes its cell, whatever width the font gives it.
            let glyph_width = if span.cells as usize == span.text.chars().count() {
                Some(cell_width)
            } else {
                None
            };
            let shaped =
                text_system.shape_line(span.text.clone().into(), font_size, &[run], glyph_width);
            lines.push((position, shaped));
        }
    }
    let cursor = frame.cursor.as_ref().map(|cursor| {
        let position = at(cursor.col, cursor.row);
        let width = cell_width * f32::from(cursor.cells);
        let shape = if focused {
            cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        let bounds = match shape {
            CursorShape::Beam => Bounds::new(position, size(px(2.), line_height)),
            CursorShape::Underline => Bounds::new(
                point(position.x, position.y + line_height - px(2.)),
                size(width, px(2.)),
            ),
            CursorShape::Block | CursorShape::HollowBlock => {
                Bounds::new(position, size(width, line_height))
            }
        };
        let text = (shape == CursorShape::Block && !cursor.text.is_empty()).then(|| {
            let run = TextRun {
                len: cursor.text.len(),
                font: regular.clone(),
                color: chrome.background,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped =
                text_system.shape_line(cursor.text.clone().into(), font_size, &[run], None);
            (position, shaped)
        });
        PreparedCursor {
            bounds,
            shape,
            text,
        }
    });
    let marked = marked.zip(frame.cursor.as_ref()).map(|(text, cursor)| {
        let position = at(cursor.col, cursor.row);
        let run = TextRun {
            len: text.len(),
            font: regular.clone(),
            color: chrome.foreground,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: None,
        };
        let shaped = text_system.shape_line(text.into(), font_size, &[run], None);
        let cover = Bounds::new(position, size(shaped.width, line_height));
        (position, shaped, cover)
    });
    Prepared {
        backgrounds,
        lines,
        cursor,
        marked,
        line_height,
    }
}

fn paint(_: Bounds<Pixels>, prepared: Prepared, chrome: Chrome, window: &mut Window, cx: &mut App) {
    let Prepared {
        backgrounds,
        lines,
        cursor,
        marked,
        line_height,
    } = prepared;
    for (bounds, color) in backgrounds {
        window.paint_quad(fill(bounds, color));
    }
    for (origin, line) in &lines {
        let _ = line.paint(*origin, line_height, TextAlign::Left, None, window, cx);
    }
    if let Some((origin, line, cover)) = marked {
        window.paint_quad(fill(cover, chrome.background));
        let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
        return;
    }
    if let Some(cursor) = cursor {
        match cursor.shape {
            CursorShape::HollowBlock => {
                window.paint_quad(outline(cursor.bounds, chrome.cursor, BorderStyle::Solid));
            }
            _ => window.paint_quad(fill(cursor.bounds, chrome.cursor)),
        }
        if let Some((origin, line)) = cursor.text {
            let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::{Root, h_flex, v_flex};
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px,
    };
    use tern_backend::Backend;
    use tern_protocol::ids::ThreadId;
    use tern_protocol::terminal::AttachEvent;
    use tern_terminal::grid::GridSize;
    use tern_ui::text;

    use super::TerminalView;

    /// A window with the drawer under the conversation and the panel beside
    /// it, as the workspace lays them out, showing one terminal in either.
    struct Host {
        view: Entity<TerminalView>,
        in_panel: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (drawer, panel) = match self.in_panel {
                false => (Some(self.view.clone()), None),
                true => (None, Some(self.view.clone())),
            };
            h_flex()
                .size_full()
                .child(
                    v_flex()
                        .flex_1()
                        .h_full()
                        .child(div().flex_1())
                        .child(div().w_full().h(px(200.)).children(drawer)),
                )
                .child(div().w(px(320.)).h_full().children(panel))
        }
    }

    fn host(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(text::SystemLocale(tern_l10n::Locale::English));
            cx.set_global(text::ChosenLocale(None));
            super::init(cx);
        });
        let (host, cx) = cx.add_window_view(|window, cx| {
            tern_ui::theme::install(cx);
            let thread = ThreadId("thread".into());
            let view = cx.new(|cx| {
                let mut view = TerminalView::new(
                    thread.clone(),
                    "term-1".into(),
                    "/tmp/project".into(),
                    None,
                    Backend::unconnected(),
                    None,
                    cx,
                );
                let snapshot = tern_terminal::testing::snapshot(thread, "term-1");
                view.receive(AttachEvent::Snapshot { snapshot }, cx);
                view
            });
            let host = cx.new(|_| Host {
                view,
                in_panel: false,
            });
            Root::new(host, window, cx)
        });
        let host = cx.update(|_, cx| {
            host.read(cx)
                .view()
                .clone()
                .downcast::<Host>()
                .expect("the root shows the host")
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (host, cx)
    }

    fn move_to_panel(host: &Entity<Host>, cx: &mut VisualTestContext) {
        host.update(cx, |host, cx| {
            host.in_panel = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui_kit::test]
    fn a_terminal_moved_to_the_panel_keeps_its_shell_screen_and_focus(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        cx.update(|window, cx| view.update(cx, |view, cx| view.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let drawer_size = view.read_with(cx, |view, _| {
            assert!(view.attached, "the drawer's first layout follows the shell");
            view.emulator.size()
        });

        move_to_panel(&host, cx);

        view.update(cx, |view, _| {
            // Still the same shell: no second attach, the history kept, and
            // the grid fitted to the panel.
            assert!(view.attached);
            assert!(view.emulator.find("cargo test", 0).1 > 0);
            assert_ne!(view.emulator.size(), drawer_size);
        });
        cx.update(|window, cx| {
            assert!(
                view.read(cx).focus.is_focused(window),
                "focus moves with it"
            );
            assert!(
                window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains(super::CONTEXT)),
                "the terminal's key context is on the focus path, so it keeps its find shortcut"
            );
        });
    }

    // Not on macOS: its shortcuts use Command, which no shell reads.
    #[cfg(any(target_os = "linux", windows))]
    #[gpui_kit::test]
    fn ctrl_desktops_keep_terminal_editing_chords_and_the_shell_interrupt(cx: &mut TestAppContext) {
        use gpui_kit::{Action, KeyContext, Keystroke};

        cx.update(|cx| {
            gpui_kit::component::init(cx);
            super::init(cx);
            let terminal = [
                KeyContext::parse("Root").unwrap(),
                KeyContext::parse(super::CONTEXT).unwrap(),
            ];
            for (key, action) in [
                ("ctrl-shift-c", super::TerminalCopy.name()),
                ("ctrl-shift-v", super::TerminalPaste.name()),
                ("ctrl-shift-a", super::TerminalSelectAll.name()),
                ("ctrl-shift-f", super::TerminalFind.name()),
                ("ctrl-c", super::TerminalInterrupt.name()),
            ] {
                let key = Keystroke::parse(key).unwrap();
                let (bindings, _) = cx
                    .key_bindings()
                    .borrow()
                    .bindings_for_input(&[key], &terminal);
                assert_eq!(
                    bindings.first().map(|binding| binding.action().name()),
                    Some(action)
                );
            }
        });
    }

    #[gpui_kit::test]
    fn find_shortcut_searches_a_terminal_in_the_panel(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        move_to_panel(&host, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.simulate_keystrokes(super::FIND_KEY);
        cx.simulate_input("cargo test");
        view.read_with(cx, |view, _| {
            let find = view.find.as_ref().expect("the terminal's find bar opens");
            assert_eq!(find.query, "cargo test");
            assert!(find.total > 0);
        });

        // An open find goes back with it to the drawer.
        host.update(cx, |host, cx| {
            host.in_panel = false;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |view, _| assert!(view.find.is_some()));
    }

    #[gpui_kit::test]
    fn an_open_find_follows_the_language(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_find(window, cx)));
        for locale in [tern_l10n::Locale::Korean, tern_l10n::Locale::English] {
            cx.update(|window, cx| {
                cx.set_global(text::ChosenLocale(Some(locale)));
                window.draw(cx).clear(cx);
            });
            view.read_with(cx, |view, cx| {
                let find = view.find.as_ref().expect("the find bar stays open");
                let shown = find.input.read(cx).presentation().placeholder().clone();
                assert_eq!(shown, crate::text::text(locale).find_in_terminal);
            });
        }
    }

    /// Tells the view the PTY has `size`, as the server does.
    fn pty_resized(view: &Entity<TerminalView>, size: GridSize, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| {
            let event = AttachEvent::Activity {
                has_running_subprocess: false,
                label: String::new(),
                cols: Some(size.cols),
                rows: Some(size.rows),
            };
            view.receive(event, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn screen_size(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> GridSize {
        view.read_with(cx, |view, _| view.emulator.size())
    }

    /// What zsh printed with zsh-autosuggestions on a PTY 57 columns wide,
    /// recorded as `b` was typed (#936). The suggestion ends in the last
    /// column, so zsh moves to the next line, clears it and comes back up.
    #[gpui_kit::test]
    fn the_prompt_stays_when_the_pty_is_narrower_than_the_view(cx: &mut TestAppContext) {
        const PROMPT: &str = "\x1b[01;32m➜  \x1b[36mtern\x1b[00m \
            \x1b[01;34mgit:(\x1b[31mmain\x1b[34m)\x1b[00m \x1b[K";
        const TYPED: &str = "b\x08b\x1b[90mrew upgrade --cask claude-code@latest\
            \x1b[39m \r\x1b[K\x1b[A\x1b[20C";
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        // Someone else has the terminal open in a narrower window.
        let pty = GridSize { cols: 57, rows: 8 };
        assert!(
            screen_size(&view, cx).cols > pty.cols,
            "the view has room for more"
        );
        pty_resized(&view, pty, cx);
        assert_eq!(screen_size(&view, cx), pty);

        view.update(cx, |view, cx| {
            view.receive(AttachEvent::Cleared, cx);
            for data in [PROMPT, TYPED] {
                let data = data.to_owned();
                view.receive(AttachEvent::Output { data }, cx);
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |view, _| {
            view.emulator.select_all();
            let text = view.emulator.selected_text().unwrap_or_default();
            assert_eq!(
                text.trim_end(),
                "➜  tern git:(main) brew upgrade --cask claude-code@latest"
            );
        });
    }

    #[gpui_kit::test]
    fn the_screen_changes_size_when_the_pty_does(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        let drawer = screen_size(&view, cx);
        pty_resized(&view, drawer, cx);

        move_to_panel(&host, cx);
        let panel = view
            .read_with(cx, |view, _| view.fitted)
            .expect("the panel's size goes to the server");
        assert_ne!(panel, drawer);
        // What the shell prints until the PTY changes is for the old size.
        assert_eq!(screen_size(&view, cx), drawer);
        pty_resized(&view, panel, cx);
        assert_eq!(screen_size(&view, cx), panel);
    }

    #[gpui_kit::test]
    fn a_snapshot_of_another_size_tells_the_server_the_views_again(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let view = host.read_with(cx, |host, _| host.view.clone());
        let fits = screen_size(&view, cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.fitted, Some(fits));
            let mut snapshot = tern_terminal::testing::snapshot(view.thread.clone(), "term-1");
            (snapshot.cols, snapshot.rows) = (Some(57), Some(8));
            view.receive(AttachEvent::Snapshot { snapshot }, cx);
            assert_eq!(view.fitted, None, "the next layout tells it again");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |view, _| assert_eq!(view.fitted, Some(fits)));
        assert_eq!(screen_size(&view, cx), GridSize { cols: 57, rows: 8 });
    }
}
