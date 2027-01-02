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
    /// The browser has a session with the server, which may do more than read where `operates`.
    SignedIn {
        operates: bool,
    },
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
    /// The user opens a finished turn to show its work, or folds it.
    FoldTurn {
        turn: String,
    },
    /// The same of steps that stand under one line, by the first of them.
    FoldSteps {
        group: String,
    },
    /// The same of what one step has to show.
    FoldStep {
        step: String,
    },
    /// The reader comes near the first row, or asks for the rows before it again.
    Older,
    /// What the text field of the thread on screen holds now, where an input method may still
    /// compose some of it. [`Turn::typed`] says what to put there instead.
    Typed {
        text: String,
        composing: bool,
    },
    /// The user sends that.
    Reply,
    /// They answer an approval by one of its choices.
    Respond {
        request: String,
        decision: Decision,
    },
    /// The user has the server send the thread on screen again, whose stream ended.
    Reread,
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
    /// What the conversation is, and its rows.
    pub talk: Option<Talk>,
    pub said: Option<TalkSplice>,
    pub composer: Option<Composer>,
    /// What the text field is to hold in place of what it has.
    pub typed: Option<String>,
    pub calls: Vec<Call>,
    /// The pages of earlier rows to fetch, which are answered as the calls are.
    pub pages: Vec<Page>,
    /// What to follow of the server from now on, and the numbers of what to follow no more.
    pub streams: Vec<Call>,
    pub ended: Vec<u32>,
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

/// What to ask the server. What it says to that goes to `Desk::answer` with the number, and that
/// it does not do it to `Desk::failed`. Of one to follow, each item goes to `Desk::streamed`, and its
/// end to `Desk::ended`.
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

/// The rows of a conversation that are before those it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub number: u32,
    pub thread: String,
    pub cursor: String,
}

/// The conversation on screen, but for its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Talk {
    pub thread: Option<String>,
    /// What shows in the place of the rows while there are none.
    pub blank: Option<Blank>,
    /// What says that the server ended the stream of the thread, so that it is as it was then.
    pub closed: Option<String>,
    pub older: Older,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Blank {
    Loading,
    /// With the words for it.
    NotLoaded {
        words: String,
    },
    NoMessages {
        words: String,
    },
}

/// What the server has before the first row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Older {
    Nothing,
    Rows,
    /// They are on their way, with the words for it.
    Loading {
        words: String,
    },
    /// They did not come, and come once the user asks again.
    Failed,
}

/// The rows of a conversation from `start` on give way to others.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkSplice {
    pub start: usize,
    pub removed: usize,
    pub rows: Vec<TalkRow>,
}

/// A row of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TalkRow {
    Message {
        id: String,
        /// Whether the user wrote it, or someone in their place, and not the agent.
        asks: bool,
        /// In Markdown.
        text: String,
        streaming: bool,
        images: Vec<Picture>,
        /// What says which other files came with it.
        files: Option<String>,
        /// How an answer ended that did not complete.
        unfinished: Option<String>,
        /// When it was written, where it shows that.
        time: Option<String>,
    },
    Plan {
        id: String,
        markdown: String,
    },
    /// A page that the agent shows, which is in this attachment.
    Page {
        id: String,
        attachment: String,
        title: String,
    },
    /// The line that the work of a finished turn is folded under.
    Turn {
        turn: String,
        words: String,
        open: bool,
    },
    /// What the turn under way says of itself.
    Working {
        words: String,
    },
    /// Steps that the agent took, under one line where there are several.
    Steps {
        id: String,
        line: Option<StepLine>,
        /// Those that show, which are none while they are folded.
        steps: Vec<Step>,
    },
    /// What the agent asks to be allowed.
    Approval {
        request: String,
        icon: Icon,
        /// What kind of thing it asks.
        label: String,
        /// What it wants to do, or the label again.
        prompt: String,
        /// The name beside that where a tool of tern's own asks.
        server: Option<String>,
        reason: Option<String>,
        /// The choices in the order they show, the first ones in sight and the others in a menu.
        choices: Vec<Choice>,
        more: Vec<Choice>,
        /// What it says that it waits for, or why nobody can answer.
        words: String,
        /// Whether it can be answered now.
        open: bool,
    },
    /// The messages that wait for the run under way.
    Queue {
        messages: Vec<Queued>,
    },
}

/// An image that a message carries, by its id at the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    pub id: String,
    pub text: String,
}

/// An answer to what the agent asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub decision: Decision,
    pub label: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Accept,
    AcceptForSession,
    AcceptAlways,
    Decline,
    Cancel,
}

/// The line that several steps stand under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepLine {
    pub words: String,
    pub icon: Icon,
    pub open: bool,
    /// How many of them failed.
    pub failed: usize,
    /// Whether the step that it names is still running.
    pub running: bool,
}

/// One step that the agent took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub words: String,
    /// The MCP server whose tool it called.
    pub server: Option<String>,
    pub icon: Icon,
    pub tone: Tone,
    pub running: bool,
    pub failed: bool,
    /// Whether it has more to show.
    pub opens: bool,
    /// What it shows, while it is open.
    pub open: Option<Vec<Detail>>,
}

/// A part of what a step has to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Detail {
    /// Words about it, such as that it is on its way.
    Note {
        words: String,
    },
    /// Prose, in Markdown.
    Prose {
        text: String,
    },
    /// Something as it was typed or printed.
    Code {
        text: String,
    },
    Diff {
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Plain,
    Warning,
    Error,
}

/// What a step or an approval is about, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Icon {
    Thinking,
    Command,
    Read,
    Edit,
    Search,
    Web,
    Mcp,
    Agent,
    Thread,
    Tool,
    Notice,
}

/// Why a call brought nothing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Failure {
    /// The server did not do it, for this reason.
    Refused { reason: String },
    /// The session may not ask for it.
    Forbidden,
    /// The connection went, or nothing came in time, so the server may have done it or not.
    Lost,
}

/// What the text field of the thread on screen goes by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Composer {
    /// Why nothing can be sent now.
    pub blocked: Option<Blocked>,
    /// What stands in the empty field while approvals wait, which a message declines.
    pub declines: Option<String>,
    /// What the button that sends is called.
    pub send: String,
    /// What failed there last, until the user goes on.
    pub failed: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Blocked {
    /// The session may only read.
    ReadOnly,
    /// The thread is not here yet, or not any more.
    NotConnected,
    /// The thread is archived or deleted.
    PutAway,
    /// The agent asks a question, which the page cannot answer yet.
    Question,
    /// What is typed asks for a side chat, which the page has no place for yet.
    SideChat,
}
