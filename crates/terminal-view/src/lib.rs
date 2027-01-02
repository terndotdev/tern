//! The terminal views: one terminal's screen, the drawer under the
//! conversation that the thread's terminals sit in with their tabs, and a
//! terminal's tab in the panel. The workspace keeps which terminals each
//! server's threads have and lays the drawer out.

pub mod settings;
pub mod surfaces;
pub mod terminal_view;
pub mod text;

pub use terminal_view::{CONTEXT, FIND_CONTEXT, TerminalEvent, TerminalView};

gpui_kit::actions!(
    tern,
    [
        /// Shows the terminals of the thread on screen under the
        /// conversation, starting one if it has none, or puts them away.
        ToggleTerminal,
        /// Starts another terminal in the thread on screen.
        NewTerminal,
        /// Ends the terminal on screen.
        CloseTerminal,
        /// Shows the thread's next terminal.
        NextTerminal,
        /// Shows the thread's previous terminal.
        PreviousTerminal,
        /// Empties the focused terminal's screen and history, and has its
        /// shell draw its prompt again.
        ClearTerminal,
    ]
);
