//! What the rows of a conversation are drawn with besides the value of each, and what the
//! user does in them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::text::TextViewState;
use gpui_kit::{Entity, Pixels, Point, SharedString};
use tern_conversation::facts::Silence;
use tern_conversation::timeline::Need;
use tern_protocol::ids::{RunId, RuntimeRequestId, ThreadId};
use tern_ui::Sends;

use crate::Uses;
use crate::conversation::Ask;
use crate::images::Images;
use crate::message_menu::MessageTarget;
use crate::rewind_dialog::Rewind;

/// The parsed texts of the answers and plans in the rows, by row, each with the text that it
/// was given. The rows on screen see what becomes of them, so none is copied as an answer
/// streams in.
pub type Kept = Rc<RefCell<HashMap<SharedString, (SharedString, Entity<TextViewState>)>>>;

/// The titles of the threads that the rows and the queue name, as they are now. One that is no
/// thread of this server has none.
pub type Titles = Rc<HashMap<ThreadId, String>>;

/// What the rows share.
#[derive(Clone)]
pub struct RowContext {
    pub uses: Arc<Uses>,
    pub titles: Titles,
    /// Who hears what the user does.
    pub asks: Sends<RowAsk>,
    /// The images that the messages carry, as fetched.
    pub images: Images,
    /// The thread's folder, which a code block's command runs in, and which relative paths of
    /// images are under.
    pub folder: Option<SharedString>,
    pub texts: Kept,
    /// The steps and messages opened, by their ids.
    pub expanded: Rc<HashSet<String>>,
    /// The text size the user chose, in pixels.
    pub text_size: f32,
    /// Whether a Mermaid fence shows as its diagram before its code.
    pub diagrams: bool,
    /// Whether the run under way is being stopped.
    pub stopping: bool,
    /// The agent of the run under way by its name, while it does not answer.
    pub silence: Option<Silence>,
    /// The approvals whose answers are on their way.
    pub responding: Rc<HashSet<RuntimeRequestId>>,
}

/// What the user does in a row, by what it showed.
pub enum RowAsk {
    /// They open or close the step or message of this id in the row `row`, whose height
    /// changes. `need` says what the stream left out of a step.
    Toggle {
        id: SharedString,
        need: Need,
        row: usize,
    },
    /// They read on from here, as with a folded message that they open, so the list follows
    /// its newest rows no longer.
    ReadHere,
    /// They open or close the group of steps whose first is this one.
    ToggleGroup(SharedString),
    /// They open or close the finished turn of this key.
    ToggleTurn(SharedString),
    /// They continue this run, which a server restart cancelled.
    Retry(RunId),
    /// They want to rewind the thread, and are asked how.
    Rewind(Rewind),
    /// They open the menu of a message at `position`, with the link the click landed on and
    /// the text selected.
    Menu {
        target: MessageTarget,
        link: Option<SharedString>,
        selected: String,
        position: Point<Pixels>,
    },
    /// They want the rows before the oldest.
    LoadOlder,
    /// The height of this row is another, as its message folds now or no longer does.
    Measure(usize),
    /// What the window does.
    Window(Ask),
}
