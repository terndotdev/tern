//! What crosses to the page and back, as JSON. `scripts/protocol-ts.py` writes the
//! page's types from this file, so it holds only the shapes `scripts/wire_schema.py`
//! reads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How the page opens.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opening {
    /// The address of the server whose page this is.
    pub origin: String,
    pub korean: bool,
}

/// What the user or the connection did. What a server streams comes by a call of its
/// own, as it is large (`Desk::shell`), and so does what it answers (`Desk::answer`).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Ask {
    Connecting,
    Connected,
    Disconnected {
        reason: String,
    },
    /// The user clicks a thread.
    Open {
        thread: String,
    },
    Pin {
        thread: String,
    },
    Unpin {
        thread: String,
    },
    Settle {
        thread: String,
    },
    Unsettle {
        thread: String,
    },
    /// The user folds a project group, or opens it.
    Fold {
        group: String,
    },
    /// The user opens or folds the snoozed or the settled threads.
    Unfold {
        shelf: Shelf,
    },
    /// What is typed in the search.
    Search {
        query: String,
    },
    /// These rows are in sight now, from `start` on and up to `end`. Only they get cards.
    Sight {
        start: usize,
        end: usize,
    },
    /// The time of `Turn::wake` has come.
    Woke,
}

/// What follows from one input.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    /// `None` where the list stays as it is.
    pub list: Option<Splice>,
    /// The cards in sight that are not as the page has them.
    pub cards: Vec<Card>,
    pub calls: Vec<Call>,
    /// When to look again, in milliseconds by the clock the page gives.
    pub wake: f64,
    /// What else the state asked for that this page does not carry out yet, by name. So
    /// nothing is left out unseen.
    pub left: Vec<String>,
}

/// What to ask the server. What it says to that, or that it does not, goes to
/// `Desk::answer` with the number.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub number: u32,
    pub method: String,
    pub input: Value,
}

/// The rows from `start` on give way to others.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Splice {
    pub start: usize,
    pub removed: usize,
    pub rows: Vec<Placed>,
}

/// A row of a splice.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Placed {
    /// The row that was at this place of the list before, as it is.
    Moved(usize),
    New(Row),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shelf {
    Snoozed,
    Settled,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Row {
    Pinned,
    Shelf {
        shelf: Shelf,
        count: usize,
        open: bool,
    },
    Group {
        group: String,
        title: String,
        badge: Badge,
        count: usize,
        open: bool,
    },
    /// The heading over the threads found by their messages.
    Found,
    Thread {
        thread: String,
        /// Under the header of its group, which names the project.
        grouped: bool,
        /// On the shelf of the threads at work.
        working: bool,
        /// How many lines its card has, which sets its height.
        lines: usize,
    },
}

/// What the row of a thread shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub thread: String,
    pub title: String,
    pub selected: bool,
    pub pinned: bool,
    pub settled: bool,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    /// Whether the pin stands first on it.
    pub pin: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Item {
    Title,
    ProjectIcon {
        badge: Badge,
        pin: bool,
    },
    ProjectName {
        name: String,
    },
    Environment {
        name: String,
    },
    Branch {
        branch: Branch,
    },
    PullRequests {
        label: String,
    },
    /// The mark of the agent that runs the thread, by its driver.
    Agent {
        driver: Option<String>,
    },
    Status {
        status: Status,
        elapsed: Option<Elapsed>,
    },
    Ago {
        ago: Ago,
    },
    Spacer,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Badge {
    /// A monogram, and its color in a light and in a dark page.
    Project {
        text: String,
        light: String,
        dark: String,
    },
    NoProject,
}

/// The branch of a thread's folder, or what is known of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Branch {
    CheckedOut(String),
    Detached,
    Reading,
    Unavailable,
    Recorded(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Approval,
    Input,
    SettingUp,
    Working,
    Waiting,
    Limited,
    Failed,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Elapsed {
    Seconds(i64),
    Minutes(i64),
    HoursMinutes(i64, i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Ago {
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
}
