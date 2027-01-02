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
    /// The keys of the groups that the user folded in this browser.
    pub folded: Vec<String>,
}

/// The words of the sidebar that the page puts where they go. What a row says comes with the
/// row.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Words {
    pub threads: String,
    pub toggle_sidebar: String,
    pub search: String,
    pub no_match: String,
    pub pinned: String,
    pub snoozed: String,
    pub settled: String,
    pub in_messages: String,
}

/// What the user or the connection did. What a server streams comes by a call of its
/// own, as it is large (`Desk::shell`), and so does what it answers (`Desk::answer`).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Ask {
    /// The user has the browser pair with this code or link, which a link can also have
    /// brought along. It is exchanged only as [`Turn::pair`] says.
    Pair {
        typed: String,
    },
    /// The exchange is over, or the server ended the session. The form says why, if there is
    /// something to say.
    NotPaired {
        problem: Option<String>,
    },
    /// The browser has a session with the server.
    SignedIn,
    /// It has none any more, and nothing of what it saw stays.
    SignedOut,
    Connecting,
    Connected,
    Disconnected {
        reason: String,
    },
    /// Whether the page is what the user works in now.
    Active {
        active: bool,
    },
    /// The user clicks a thread.
    Open {
        thread: String,
    },
    /// The address of the page leads to this thread now, or to none.
    Go {
        thread: Option<String>,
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
    /// What is typed in the search, where an input method may still compose some of it.
    Search {
        query: String,
        composing: bool,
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
    /// Each part of the page is `None` where it stays as it is.
    pub form: Option<Form>,
    pub link: Option<Link>,
    pub place: Option<Place>,
    pub folded: Option<Vec<String>>,
    pub list: Option<Splice>,
    /// Whether the search leaves no thread.
    pub none_match: Option<bool>,
    /// The code to pair with now.
    pub pair: Option<String>,
    /// The cards in sight that are not as the page has them.
    pub cards: Vec<Card>,
    pub calls: Vec<Call>,
    /// When to look again, in milliseconds by the clock the page gives.
    pub wake: f64,
    /// What else the state asked for that this page does not carry out yet, by name. So
    /// nothing is left out unseen.
    pub left: Vec<String>,
}

/// The form that pairs the browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    pub pairing: bool,
    pub problem: Option<String>,
}

/// How the connection to the server is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Link {
    Connecting,
    /// It is there, and the threads are not all.
    Loading,
    Connected,
    /// With the reason that the page gave.
    Disconnected {
        reason: String,
    },
}

/// Where the user is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub thread: Option<String>,
    /// What the top bar says of it, once the server lists it.
    pub open: Option<Opened>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub title: String,
    pub project: String,
    pub badge: Badge,
    /// Nothing for a thread at rest.
    pub status: Option<Said>,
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
        name: String,
    },
    PullRequests {
        label: String,
    },
    /// The mark of the agent that runs the thread.
    Agent {
        mark: Mark,
    },
    Status {
        said: Said,
    },
    /// How long ago the thread was active.
    Ago {
        words: String,
    },
    Spacer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mark {
    Codex,
    Claude,
    Google,
    /// That of an agent with none of its own.
    Other,
}

/// How a thread is doing, and the words for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Said {
    pub status: Status,
    pub words: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
