//! What the window knows, and the one place that changes it: an [`Input`]
//! comes in, and [`State::apply`] takes it (docs/state.md). It uses no GPUI,
//! so a test needs no window.
//!
//! The app is checked a second time with this file as a private module of its
//! own, where rustc finds what nobody uses (docs/ci.md, "The app's second
//! check"). So the paths in here start with `super::`, not `crate::`, and where
//! a lint on a public item fires in only one of the two checks and has to be
//! silenced, that takes `#[allow]`: the other check would leave `#[expect]`
//! unfulfilled.
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::wildcard_enum_match_arm
)]

mod accounts;
mod actions;
mod answers;
mod answers_left;
mod archive;
mod beside;
mod browsers;
mod claude_setup;
mod clock;
mod composer;
mod connected;
mod conversation;
mod devices;
mod docker;
mod drafts;
mod failure;
mod file_saves;
mod files;
mod for_window;
mod git;
mod google_sign_in;
mod leaving;
mod left_unsaved;
mod notice;
mod on_link;
mod on_screen;
mod on_stream;
mod open_files;
mod openings;
mod pages;
mod panels;
mod pictures;
mod place;
mod route;
mod seen;
mod sending;
mod server;
mod settings;
pub mod settings_page;
mod setup_terminals;
mod side_chats;
mod sidebar;
mod step_agents;
mod subagents;
mod talk;
mod terminals;
mod tools;
mod watches;
mod workflows;

use tern_core::Instant;

pub use accounts::{
    AccountAsk, AccountChange, AccountEffect, AccountNews, AccountPrefs, AccountRequest,
    AccountStep, Looked, Reading, Save, StepEnd, Stepped,
};
pub use answers::{AnswerAsk, Carried, File, QuestionKey, ShownQuestion};
pub use beside::{Beside, BesideConversation, Target};
pub use browsers::{AgentRefusal, BrowserChange, BrowserPage, BrowserUse, OpenedBrowser};
pub use claude_setup::{ClaudeSetupChange, ClaudeSetupRequest, HeldBack, ToSend, Unsent};
pub use clock::Counts;
pub use conversation::{CommandsOf, ShownControls};
pub use devices::{DevicesChange, DrawnDevice};
pub use docker::{DockerId, ShownDocker};
pub use drafts::{DraftPlace, EditAsk, PicksFor, QueueNotice, TakesPicked};
pub use failure::Failure;
use file_saves::Writer;
pub use file_saves::{SaveChange, SaveEffect, WriteRequest, Wrote};
pub use files::{FileAsked, FileChange, FileNotice};
use for_window::ForWindow;
pub use for_window::{Computer, Launch, OpeningFile, Picker};
pub use git::{
    DraftAsk, DraftChange, GitAction, GitAsk, GitChange, GitConfirm, GitEffect, GitRequest,
    StashChange, StashEnded, StashPlace, StashRequest, Threads,
};
use jiff::Timestamp;
pub use leaving::{Leave, LeaveChange, LeaveEffect, QUIT_WAIT};
pub use left_unsaved::LeftUnsavedChange;
pub use notice::Notice;
use on_screen::OnScreen;
pub use on_stream::StreamId;
pub use open_files::{FileId, OpenFile, OpenFileChange, Placed, Trees};
pub use openings::Made;
pub use pages::{Layer, LayerId, ListingKind, PageChange};
pub use panels::{Panel, PanelCame, PanelChange, PanelPrefs, Slot, TabChange};
pub use pictures::PictureId;
pub use place::PlaceId;
use place::{Draft, OnThread, Place};
pub use route::{LeftOfEvent, route};
pub use seen::{Tell, alert_key};
pub use sending::{CannotSend, SendAsk, Sought};
use server::is_of_projects;
pub use server::{
    AccessId, LimitsChange, LimitsRequest, Link, ProjectMoved, ProvidersAsOf, Server, ServerId,
    ServerStatus, TaskChoicesAsOf,
};
use settings_page::{OpenSettings, SettingsChange};
pub use setup_terminals::{SetupSays, SetupTerminalId};
pub use side_chats::{NoSideChat, SideChatChange, SideChatEnd};
pub use sidebar::{Click, FoundMessage, SidebarChange, SidebarPrefs};
pub use step_agents::{PickedStep, StepAgent, StepAgentPick};
pub use subagents::SubagentChange;
use talk::Keeps;
pub use talk::{Compose, OpenTalk, Pane, ShownTalk, Starts, TalkAsk, TalkChange, TalkFailure};
pub use terminals::{Refocus, TerminalAct, TerminalAsk, TerminalChange, TerminalId};
use tern_composer::command::Setting;
use tern_connections::form::{Form, Step};
use tern_connections::no_node::NoNode;
use tern_connections::servers::{ServerKey, ServerProject, Servers};
use tern_conversation::context::ContextUsage;
use tern_conversation::file_saves::{Newer, Refreshed};
use tern_conversation::side_chat::Fork;
use tern_core::outgoing::Outgoing;
use tern_core::panel::close_key::Press;
use tern_core::panel::owners::Owner;
use tern_core::{Answer, Ticket, Unique, is_settled};
use tern_devices::apart::ScreenWindow;
use tern_devices::device_tabs::LIST;
use tern_git::draft::Toolbar;
use tern_l10n::Locale;
use tern_notifications::badge::Badge;
use tern_notifications::mutes::Mutes;
use tern_notifications::present::DismissToasts;
use tern_notifications::workflows::News;
use tern_protocol::command::Command;
use tern_protocol::device::DeviceCloseInput;
use tern_protocol::ids::{CommandId, MessageId, ProjectId, ThreadId};
use tern_protocol::preview_automation::ReportInput;
use tern_protocol::project::{ProjectMutation, SearchContentsInput};
use tern_protocol::server::{FavoriteChange, ServerConfig, ServerProvider, ServerSettings};
use tern_protocol::shell::{ArchivedShellSnapshot, ShellStreamItem, ThreadShell};
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::claude_install::Phase;
use tern_providers::claude_shown::{ShownAccounts, ShownAdding};
use tern_providers::model_options::RememberedOptions;
use tern_providers::models::{ModelChoice, Models};
use tern_providers::setup::Progress;
use tern_scheduled::server::ScheduledState;
use tern_scheduled::workflows::doing::FormAnswer;
use tern_scheduled::workflows::shown::ShownWorkflows;
use tern_scheduled::workflows::state::CommandId as WorkflowCommandId;
use tern_sidebar::archive::ShownArchive;
use tern_sidebar::awaited::{Awaited, Leaving, Origin};
use tern_sidebar::command::{pin_thread, settle_thread, unpin_thread, unsettle_thread};
use tern_sidebar::no_project::Refusal;
use tern_sidebar::pin_order;
use tern_sidebar::undo::{Action, Undo};
use tern_thread_panel::agents::{Fold, SubagentsFold};
pub use tools::ShownTools;
pub use watches::{Said, Watch, WatchId};
pub use workflows::WorkflowsChange;

/// What the user asks of the thread on screen by a command that does not name it.
/// What must not be lost, such as a title they typed, is an [`Input`] that says
/// which thread it is for.
pub enum Ask {
    /// To settle it, or to bring it back when it is settled.
    ToggleSettle,
    TogglePin,
    RegenerateTitle,
    /// To start on this model or in this mode, of a new thread. What a thread goes on
    /// with names it ([`Input::Set`]).
    StartOn(Setting),
    /// To show more or less of its subagents in the thread panel.
    FoldAgents(Fold),
    Terminals(TerminalAsk),
    Git(GitAsk),
}

/// What reaches the window and changes what it knows.
pub enum Input {
    /// The user asks this of what was drawn last. It is dropped once the window is
    /// elsewhere: they did not mean what came in its place.
    At(PlaceId, Ask),
    /// The language tern shows is another one now.
    Language(Locale),
    /// The window goes to this thread of the server on screen, or to none.
    Select(Option<ThreadId>),
    /// It goes to a thread that the user found in the palette by this query.
    SelectFound {
        thread: ThreadId,
        query: Option<String>,
    },
    /// It goes to a thread that the lists may leave out, under this title.
    SelectUnlisted {
        thread: ThreadId,
        title: String,
        /// The thread it was opened from, whose panel its own goes with if the lists do
        /// leave it out.
        parent: Option<ThreadId>,
    },
    /// It goes to a new thread in this project of the server on screen, if that lists it.
    /// When it `carries`, it takes the place of the new thread on screen, with what was
    /// typed and chosen for that one.
    Draft {
        project: ProjectId,
        carries: bool,
    },
    /// The user picks this for a thread, which need not be the one on screen: it can be
    /// that of the conversation beside it, or one that a dialog asked about.
    Set {
        thread: ThreadId,
        setting: Setting,
    },
    /// The options that the user last chose for each model, as the preferences have them
    /// now.
    ModelOptions(RememberedOptions),
    PickerOpened(Picker),
    PickerClosed(Picker),
    /// The thread panel opens or closes.
    ThreadPanel {
        open: bool,
    },
    /// Whether the user has the thread panel show how much the thread uses now.
    ShowsResources(bool),
    Pages(PageChange),
    /// The user does this on the settings page.
    SettingsPage(SettingsChange),
    /// The server on screen sent its archived threads, or could not.
    ArchiveRead(Answer<ArchivedShellSnapshot>),
    /// Tern is held to its start screen for this, or no longer is.
    Locked(Option<NoNode>),
    /// This thread starts on the server on screen for the user, and opens once that
    /// lists it.
    Starting(ThreadId),
    /// The server started a thread for the user.
    Launched {
        server: ServerId,
        thread: ThreadId,
    },
    /// The work of a thread goes on in a new one, which starts with this message.
    Moving {
        from: ThreadId,
        first: MessageId,
    },
    /// This message did not go to a server.
    MessageRefused(MessageId),
    /// The user wants a new thread without a project on the server on screen. When
    /// it `carries`, it takes the place of the new thread there, with what was typed
    /// and chosen for that one.
    StartWithoutProject {
        carries: bool,
    },
    /// The server answered [`Request::MakeNoProject`], or can no longer.
    NoProjectMade(Answer<Made>),
    /// The user did something on the server on screen, at this place in the window.
    Send(Box<Command>, Origin),
    /// The user asked for this where that server was on screen. It can be another by now, as
    /// a dialog and a menu stay open.
    SendTo {
        server: ServerKey,
        command: Box<Command>,
    },
    /// The same of a project.
    ChangeProject {
        server: ServerKey,
        change: Box<ProjectMutation>,
    },
    /// The user settles these threads of the server on screen together. The one on
    /// screen gives way to the next once the server settled it.
    Settle {
        threads: Vec<ThreadId>,
        origin: Origin,
    },
    /// The user takes back the latest actions that the sidebar's footer names. This
    /// is what time it is, by which a snooze to put back is over or not.
    Undo(Timestamp),
    /// The user wants a title that fits the conversation of this thread.
    RegenerateTitle {
        thread: ThreadId,
        origin: Origin,
    },
    Sidebar(SidebarChange),
    /// The server took a command, as its rows' change with this number, or refused it.
    CommandAnswered {
        server: ServerId,
        command: CommandId,
        taken: Option<u64>,
        /// The computer's time as it came, by which the thread after a settled one is snoozed
        /// or not.
        time: Timestamp,
    },
    /// The window follows the server at `key`, in place of what it followed there.
    ServerFollowed {
        key: ServerKey,
        id: ServerId,
        token: String,
    },
    /// The window no longer follows the server. If it was on screen, the one after
    /// it is.
    ServerDropped(ServerKey),
    /// The window works on this server now, once it let go of the one before.
    ServerShown(ServerKey),
    /// The window lets go of the server on screen, and of the thread there. It comes before
    /// that server is dropped or paired again: what was typed in its files is written over
    /// the connection that is still there.
    ServerLeft,
    Linked {
        server: ServerId,
        link: Link,
    },
    Shell {
        server: ServerId,
        item: ShellStreamItem,
        /// The computer's time as it came, by which a thread is snoozed or not.
        time: Timestamp,
    },
    /// What the server can run, which it sends first on each connection.
    Config {
        server: ServerId,
        config: Box<ServerConfig>,
        /// The computer's time as it came, by which a usage window has reset or not.
        time: Timestamp,
    },
    Providers {
        server: ServerId,
        providers: Vec<ServerProvider>,
        /// As in [`Self::Config`].
        time: Timestamp,
    },
    Settings {
        server: ServerId,
        settings: Box<ServerSettings>,
    },
    Limits(LimitsChange),
    /// The Claude accounts on this computer change so, at this time by its clock.
    Accounts {
        change: AccountChange,
        time: Timestamp,
    },
    ClaudeSetup(ClaudeSetupChange),
    /// A terminal in which an agent is set up says this of its shell.
    SetupTerminal {
        terminal: SetupTerminalId,
        says: SetupSays,
    },
    /// The window saw this account of Google's `agy` signed in on this computer, by its id,
    /// or none.
    GoogleSeen(Option<String>),
    Workflows(WorkflowsChange),
    /// The server says how its scheduled tasks are.
    ScheduledTasks {
        server: ServerId,
        tasks: ScheduledState,
    },
    /// These are the threads and the runs that the user muted by now.
    Muted(Mutes),
    /// These have an alert by now that the user has not seen.
    Unseen(Badge),
    /// How far the setup of a provider instance of the server is.
    ProviderSetup {
        server: ServerId,
        instance: String,
        progress: Progress,
    },
    /// The user asks the server on screen to check a provider instance, on its
    /// card.
    CheckProvider {
        instance: String,
        input: RefreshProvidersInput,
    },
    /// It answered [`Request::CheckProvider`], or can no longer.
    ProviderChecked {
        server: ServerId,
        instance: String,
        answer: Answer<()>,
    },
    /// The user asks the server on screen to check a provider instance, or all of
    /// them, above a composer.
    CheckProviders(Option<String>),
    /// The server on screen ended a check of its providers.
    ProvidersChecked(Result<(), String>),
    /// The user starred a model of the server on screen, or no longer does.
    Starred(FavoriteChange),
    ConnectForm(Step),
    /// The user opens a file that a message on the server on screen carries.
    OpenAttachment {
        attachment: String,
        opening: OpeningFile,
    },
    /// The server on screen sent the bytes of this attachment, or could not. It is one
    /// that the user opens or an image that a conversation shows.
    AttachmentCame(String),
    Terminals(TerminalChange),
    Panel(PanelChange),
    Subagents(SubagentChange),
    SideChats(SideChatChange),
    Talk(TalkChange),
    Devices(DevicesChange),
    /// This server sends from now on what agents ask of the browser tabs, on a connection on
    /// which it was not told yet which there are.
    BrowsersFollowed(ServerId),
    /// How the press of the shortcut that closes the panel's tab goes on.
    CloseTabPress(Press),
    Git(GitChange),
    Saves(SaveChange),
    /// tern is to end.
    Leave(LeaveChange),
    Files(FileChange),
    /// Something failed that no conversation says, whichever server is on screen
    /// or none.
    Failed(Failure),
    /// The user put what failed away, or goes on with something else.
    FailureGone,
    /// The footer has this to say from now on, or nothing.
    Notice(Option<Notice>),
    /// What the user does with what they are told of files that servers went without.
    LeftUnsaved(LeftUnsavedChange),
    /// The window became the one the user works in, or no longer is.
    Activated(bool),
    /// What a server streams said this.
    Watched {
        id: WatchId,
        said: Said,
    },
    /// An update of the window is over, so what shows now stays. What a server streams only
    /// while it shows follows here, and not with each input: a thread that the window passed
    /// through is not asked about, and one that it came back to goes on. The terminal in front
    /// in the panel or in the drawer gets its view, the branches are asked for that the
    /// sidebar shows, and the servers hear which browser tabs
    /// there are and that the user sees a thread that a page covered. It is known then as well
    /// when the notice of a usage limit reads differently, by what time it is. It comes where
    /// the state [lags](State::lags).
    UpdateEnded(Timestamp),
    /// Something else on screen counts the seconds now.
    Counts(Counts),
    /// The time [`Wakes`] named has come. This is what it is by the computer's
    /// clock.
    Woke(Timestamp),
}

/// What an input leads to outside the state, for the window to carry out.
pub struct Out {
    pub requests: Vec<Request>,
    pub effects: Vec<Effect>,
    /// Where the user did what the server refused, by which the window chooses
    /// where to say so. Only [`Input::CommandAnswered`] can tell it.
    pub refused: Option<Origin>,
    /// Whether [`Input::Shell`] changed a row, or [`Input::Linked`] made the server
    /// reachable or ended that it was. What is left of the old code goes by it.
    pub changed: bool,
    /// The projects that have another folder since [`Input::Shell`]. The old code
    /// takes along what it keeps by the folder.
    pub moved: Vec<ProjectMoved>,
    pub reply: Option<Reply>,
}

/// What the window does with the text or bytes it holds, which do not go through the state.
/// Only the input that is about them has one, for whoever sent it.
#[derive(Debug, PartialEq)]
pub enum Reply {
    /// Where find opens in the thread of [`SidebarChange::Clicked`].
    FindAt(FoundMessage),
    /// The user opened the attachment of [`Input::AttachmentCame`]. An image has none.
    Opening(OpeningFile),
    /// Whether the text of [`SaveChange::Refreshed`] shows.
    Refreshed(Refreshed),
    /// What to show in place of the edits that [`SaveChange::Reload`] let go. There is none
    /// where there was nothing to choose.
    Reloaded(Newer),
    /// Whose panel the file of [`FileChange::Came`] is for. There is none where nobody waits
    /// for it any more.
    ReadFor(Owner),
    /// The panel whose Search tab the lines of [`FileChange::Found`] are for, and its own
    /// number for the search.
    FoundFor { slot: Slot, ticket: u64 },
    /// The Files tab of [`OpenFileChange::Tree`].
    Tree(Unique),
    /// Where the file of [`OpenFileChange::Read`] shows.
    Shows(Placed),
    /// Whether that of [`SideChatChange::Start`] is on its way.
    SideChat(Result<(), NoSideChat>),
    /// The browser tab of [`BrowserChange::Open`] or [`BrowserChange::OpenForAgent`].
    Browser(OpenedBrowser),
    /// What the composer of [`TalkChange::Turned`] holds now.
    Draft(tern_composer::drafts::Draft<File>),
    /// What goes into the composer of [`TalkChange::BringBack`], one after the other.
    Returned(Vec<tern_composer::returned::Insertion<PictureId>>),
    /// What takes the files of [`TalkChange::Picked`]. There is none where the conversation
    /// that they were picked for is gone.
    Picked(TakesPicked),
    /// A composer sent the message of [`Input::MessageRefused`]. This is the conversation to
    /// say so in, where that composer is still there.
    TakenBack(Option<Pane>),
    /// Whether the window of [`LeaveChange::Closing`] can close at once.
    Closes(bool),
}

impl Out {
    pub fn nothing() -> Self {
        Self {
            requests: Vec::new(),
            effects: Vec::new(),
            refused: None,
            changed: false,
            moved: Vec::new(),
            reply: None,
        }
    }

    fn of(changed: bool) -> Self {
        Self {
            changed,
            ..Self::nothing()
        }
    }

    /// Which of it the user saw come up follows once the input is taken in
    /// ([`State::note_on_screen`]).
    fn tell(&mut self, server: &ServerKey, news: News) {
        if news != News::default() {
            self.effects.push(Effect::Tell(Tell {
                server: server.clone(),
                news,
                on_screen: Vec::new(),
            }));
        }
    }
}

/// What has to exist outside the state. What it does not name ends.
pub struct Open {
    /// The servers the window follows, each over a connection of its own.
    pub connected: Vec<ServerId>,
    /// Those the user removed while a file was being written. Of each the connection stays
    /// for its writes, and nothing it says comes in any more.
    pub finishing: Vec<ServerId>,
    /// The terminals that have a view, which keeps their screen while another
    /// thread or server shows. A shell is followed once its view is drawn.
    pub terminals: Vec<TerminalId>,
    /// Those in which an agent is set up, which have a view until that is over.
    pub setup_terminals: Vec<SetupTerminalId>,
    /// The streams that something still shows.
    pub watches: Vec<WatchId>,
    /// Whether tern is kept awake, so that it also sees in the background when a Claude
    /// account resets that it waits for.
    pub awake: bool,
    /// The panels, each with a place for what its tabs show.
    pub panels: Vec<OpenPanel>,
    /// The devices of the thread on screen, each with something that draws it.
    pub devices: Vec<DrawnDevice>,
    /// The window of one of them or of the mirrored Mac app, which goes back to its place
    /// where it closed for a while.
    pub screen_window: Option<ScreenWindow>,
    /// Whether something mirrors another Mac app's window. Only macOS can.
    pub mac_app: bool,
    /// What draws the containers of this computer.
    pub docker: Option<DockerId>,
    /// The pages over the conversation, the lowest first. The window has their views and
    /// where the keys go back to as each closes.
    pub layers: Vec<(Layer, LayerId)>,
    /// The page of the workflows, which keeps its view also while a thread that it led to has
    /// its place.
    pub workflows: Option<LayerId>,
    /// The two conversations, the main one first.
    pub talks: [OpenTalk; 2],
}

/// What a panel shows of files, and its browser tabs.
pub struct OpenPanel {
    pub slot: Slot,
    pub files: Vec<FileId>,
    /// The Files tabs, each with its tree.
    pub trees: Vec<Unique>,
    /// The browser tabs, which keep their pages also while they are off screen.
    pub browsers: Vec<Unique>,
    /// Whether it has the list to pick a device from.
    pub device_list: bool,
}

/// Something the state asks, of a server but for the last.
pub enum Request {
    /// To do this. Its answer comes over the server's channel.
    Dispatch {
        server: ServerId,
        command: Box<Command>,
    },
    /// To change one of its projects.
    ChangeProject {
        server: ServerId,
        change: Box<ProjectMutation>,
    },
    /// To make its No project, unless that is there, and to say which one it is.
    MakeNoProject {
        server: ServerId,
        ticket: Ticket<Made>,
    },
    /// To check one provider instance, and to say so itself once that is done.
    CheckProvider {
        server: ServerId,
        instance: String,
        input: RefreshProvidersInput,
        ticket: Ticket<()>,
    },
    /// To check one provider instance or all of them. Its end comes as
    /// [`Input::ProvidersChecked`].
    CheckProviders {
        server: ServerId,
        instance: Option<String>,
    },
    /// To send how far the setup of these provider instances is, and of no others.
    FollowSetup {
        server: ServerId,
        instances: Vec<String>,
    },
    /// To stream the items of this thread to the main conversation in place of the one
    /// before, or of none.
    FollowConversation {
        server: ServerId,
        thread: Option<ThreadId>,
    },
    /// The same to the conversation beside it.
    FollowBeside {
        server: ServerId,
        thread: Option<ThreadId>,
    },
    /// To end this terminal's shell, if it has not ended, and to no longer follow
    /// it.
    CloseTerminal {
        server: ServerId,
        thread: ThreadId,
        terminal: String,
    },
    /// To stream this, which comes as [`Input::Watched`], for as long as [`Open`] names it.
    Watch {
        server: ServerId,
        id: WatchId,
        watch: Watch,
    },
    Limits {
        server: ServerId,
        request: LimitsRequest,
    },
    /// This one is for the disk of this computer or for a server on it.
    Accounts(AccountRequest),
    ClaudeSetup {
        server: ServerId,
        request: ClaudeSetupRequest,
    },
    /// To take a message. How that went comes as [`Input::CommandAnswered`],
    /// [`Input::Launched`] or [`Input::MessageRefused`].
    Send {
        server: ServerId,
        send: ToSend,
    },
    /// To send the bytes of an attachment, which come as [`Input::AttachmentCame`].
    LoadAttachment {
        server: ServerId,
        attachment: String,
    },
    /// To send the text of this file, which comes as [`FileChange::Came`].
    ReadFile {
        server: ServerId,
        cwd: String,
        path: String,
        line: Option<u32>,
    },
    /// To search the files for this in place of what they are searched for now. The lines
    /// come as [`FileChange::Found`].
    SearchFiles {
        server: ServerId,
        number: Unique,
        input: SearchContentsInput,
    },
    StopSearch {
        server: ServerId,
    },
    /// To search the messages of its threads, which comes as [`SidebarChange::Found`].
    SearchMessages {
        server: ServerId,
        query: String,
    },
    /// To send its archived threads. The answer comes as [`Input::ArchiveRead`].
    ReadArchive {
        server: ServerId,
        ticket: Ticket<ArchivedShellSnapshot>,
    },
    /// The answers to what has one come as [`WorkflowsChange::Answered`].
    Workflows {
        server: ServerId,
        request: tern_scheduled::workflows::server::Request,
    },
    Git {
        server: ServerId,
        request: GitRequest,
    },
    /// To close this device on a thread.
    CloseDevice {
        server: ServerId,
        input: DeviceCloseInput,
    },
    /// To take in which browser tabs its threads have here.
    TellBrowsers {
        server: ServerId,
        report: ReportInput,
    },
    /// To take the answers to questions, with the files of each by question id. How that
    /// went comes as that of a command does.
    Answer {
        server: ServerId,
        command: Box<Command>,
        attached: Vec<(String, Vec<Outgoing>)>,
    },
    /// To write a file. The answer comes as [`SaveChange::Answered`].
    WriteFile(WriteRequest),
    /// This one is for this computer's `git`, not for a server.
    Stash(StashRequest),
}

/// Something the window does once.
#[derive(Debug)]
pub enum Effect {
    /// The window is on another thread, a new one or none. The conversation, the panel and
    /// all else that shows what is of it follow.
    Moved,
    /// The window is on another server, or on none as the last one went. What shows of a
    /// server with no thread follows.
    ServerCame,
    /// Another panel is on screen now.
    PanelCame(PanelCame),
    /// The panel of the new thread in this project is the thread's now that it became.
    PanelTaken {
        project: ProjectId,
        thread: ThreadId,
    },
    /// Another conversation, or none, shows beside the one on screen.
    BesideMoved,
    /// The side chat on its way is not any more. An agent that asked for it hears that, and
    /// the user where they did.
    SideChatEnded {
        fork: Fork,
        end: SideChatEnd,
        by_user: bool,
    },
    /// A message waits for the SDK, which the user is asked to have installed.
    AskForSdk {
        server: ServerKey,
        instance: String,
    },
    /// This conversation looks for what went to its thread by a connection that is no more,
    /// and says what of it is there ([`TalkChange::LookedFor`]).
    LookFor(Pane, Vec<Sought>),
    /// The Files tabs on screen show the tree of another folder. The trees are told before
    /// anything else comes in, as one lets go of its file as it is.
    TreesMoved,
    /// A server has this to tell the user, on screen or not.
    Tell(Tell),
    /// The server has no No project to start a thread without a project in.
    NoProjectRefused(Refusal),
    /// The user asked for something of a server that the window follows no more.
    ServerGone,
    /// The server kept a title it was asked to change: it fits already.
    TitleKept,
    /// The server made no title, with the reason if it said one.
    TitleFailed(Option<String>),
    /// The user, or an agent, closed the terminal drawer on screen, or its last
    /// terminal. The next launch leaves it closed.
    DrawerClosed,
    Accounts(AccountEffect),
    HeldBack(HeldBack),
    /// What the user had the server do by this command came to nothing. Unless what it was
    /// about is on screen, which says so there, the window tells it and puts it away.
    WorkflowActFailed {
        server: ServerId,
        command: WorkflowCommandId,
    },
    /// The form of the workflows' page with this number hears this, once.
    FormAnswered {
        form: Unique,
        answer: Box<FormAnswer>,
    },
    /// The list to pick a device from shows in the panel on screen, as the user or an agent
    /// asked. The server lists its devices again, as upstream does each time the tab shows.
    DeviceListShown,
    /// The keys go there, as what the user asked of a terminal is done.
    Refocus(Refocus),
    Git(GitEffect),
    Save(SaveEffect),
    Leave(LeaveEffect),
    /// A composer holds something else now.
    Compose(Compose),
    /// Something came back to this composer, which takes it once nothing is being composed
    /// there ([`TalkChange::BringBack`]).
    DraftBack(Pane),
    /// This composer holds the edit of a message that left the queue, and is to give its
    /// text ([`TalkChange::EditOvertaken`]).
    EditOvertaken(Pane),
    /// A single choice showed for long enough, so the user goes on from it with what the
    /// composer holds.
    AnswerOn(Pane),
    /// This question waits still as its thread came again, so what the composer holds is its
    /// answer ([`AnswerAsk::Holds`]), and one that was sent is back as one that was refused.
    AnswerCarried(Pane, QuestionKey, Carried),
    /// The answer from this composer was refused. It gets back what it does not have
    /// something else for by now ([`AnswerAsk::BringBack`]).
    AnswerRefused(Pane),
}

/// What the views draw that the window does not draw itself. A view draws again
/// when its part differs from the last one.
#[derive(Debug, PartialEq)]
pub struct Shown {
    /// For the times ago on the Workflows page: another number each half minute.
    pub half_minutes: u64,
    /// The line under the composer of the new thread on screen, and the place it is of.
    pub toolbar: Option<(PlaceId, Toolbar)>,
    /// How full it says the model's context is, for the thread panel.
    pub context: Option<ContextUsage>,
    /// What that one and the one beside it draw of themselves.
    pub talks: [ShownTalk; 2],
    /// What the controls of their composers show and change.
    pub controls: [Option<ShownControls>; 2],
    /// What the menus of their composers offer.
    pub commands: [Option<CommandsOf>; 2],
    /// What the conversation beside it is given.
    pub beside: BesideConversation,
    pub accounts: ShownAccounts,
    /// How far adding a Claude account is.
    pub adding: Option<ShownAdding>,
    /// How far the install of Claude Code on the server on screen is, and its terminal.
    pub installing: Option<(Phase, SetupTerminalId)>,
    /// The providers of the server on screen, which the settings read whole.
    pub providers: Option<ProvidersAsOf>,
    /// What the trees of the Files tabs on screen show, if there are any.
    pub trees: Option<Trees>,
    /// What the other tools of the panel on screen go by.
    pub tools: ShownTools,
    pub docker: Option<ShownDocker>,
    pub archive: Option<(LayerId, ShownArchive)>,
    pub settings: Option<OpenSettings>,
    pub workflows: Option<ShownWorkflows>,
    /// The model picker on that page.
    pub step_agent: Option<StepAgent>,
    /// As of when the scheduled tasks of the server on screen are.
    pub scheduled: Option<(ServerId, Unique)>,
    /// As of when what such a task can be made of is.
    pub task_choices: Option<TaskChoicesAsOf>,
    /// The alerts about what the user sees, which they need no longer. There are none while
    /// the window is not the active one.
    pub seen: Vec<DismissToasts>,
}

/// When the state wants to look again though nothing comes in. Each time is one
/// it keeps, never one worked out from now, which would never come.
pub struct Wakes {
    clock: Instant,
    /// As a thread that waited for its work is told of.
    news: Option<Instant>,
    /// As the server may hear again that the user saw the thread on screen.
    visit: Option<Instant>,
    /// As the latest actions can no longer be undone.
    undo: Option<Instant>,
    /// As what the last Git action did no longer shows.
    git_report: Option<Instant>,
    /// As a server reads the limits of its providers again.
    limits: Option<Instant>,
    /// As something of the Claude accounts is due.
    accounts: Option<Instant>,
    /// As the user has paused for long enough for an edit to be written.
    save: Option<Instant>,
    /// As the connection of a removed server goes though a write has not ended.
    finishing: Option<Instant>,
    /// As the notice that a file could not open goes.
    file_notice: Option<Instant>,
    /// As a side chat that is not listed is given up.
    side_chat: Option<Instant>,
    /// As tern ends though something is not saved yet.
    leaving: Option<Instant>,
    /// As the notice of a usage limit above a composer reads differently.
    limit_notice: Option<Instant>,
    /// As a composer goes on from the question that a single choice was picked for.
    choice: Option<Instant>,
    /// As the messages are searched for what the user typed.
    search: Option<Instant>,
    /// As a device that closed is waited for no longer.
    device: Option<Instant>,
}

impl Wakes {
    pub fn earliest(self) -> Instant {
        let Self {
            clock,
            news,
            visit,
            undo,
            git_report,
            limits,
            accounts,
            save,
            finishing,
            leaving,
            file_notice,
            side_chat,
            limit_notice,
            choice,
            search,
            device,
        } = self;
        let others = [
            news,
            visit,
            undo,
            git_report,
            limits,
            accounts,
            save,
            finishing,
            leaving,
            file_notice,
            side_chat,
            limit_notice,
            choice,
            search,
            device,
        ];
        others.into_iter().flatten().fold(clock, Instant::min)
    }
}

/// Whether a server says something by `input`, or the window of it, after which the sidebar's
/// list may be another.
fn is_news_of_the_list(input: &Input) -> bool {
    matches!(
        input,
        Input::Language(_)
            | Input::ServerFollowed { .. }
            | Input::ServerDropped(_)
            | Input::Linked { .. }
            | Input::Shell { .. }
            | Input::Config { .. }
            | Input::Providers { .. }
    )
}

/// What the window knows, grouped by how long it lasts.
pub struct State {
    window: ForWindow,
    /// Every server the window follows, in the order they were added. The active
    /// one is the one it works on.
    servers: Servers<Server>,
    on_screen: OnScreen,
}

impl State {
    pub fn new(launch: Launch, now: Instant) -> Self {
        let mut state = Self {
            window: ForWindow::new(launch, now),
            servers: Servers::default(),
            on_screen: OnScreen::new(),
        };
        if state.window.panel_at_launch().is_some() {
            state.open_empty_panel();
        }
        state
    }

    /// Takes one input in. Nothing else changes the state.
    ///
    /// What is over by `now` ends with [`Input::Woke`] alone, whose time stays in
    /// [`Wakes`] until then. The window draws nothing for some inputs: one that ended
    /// it would put the wake off, and what is on screen would stay as it was.
    pub fn apply(&mut self, input: Input, now: Instant) -> Out {
        let (on_view, place) = (self.on_view(), self.place());
        // The rows say when a thread was last changed, and by what the user saw of it.
        let rows = matches!(&input, Input::Shell { server, .. } if self.on_screen_is(*server));
        if is_news_of_the_list(&input) {
            self.window.sidebar_mut().note_news();
        }
        let mut found_by = None;
        if let Input::SelectFound { query, .. } = &input {
            found_by.clone_from(query);
        }
        let mut out = self.change(input, now);
        self.follow_link();
        self.compare(now, &mut out);
        if rows || self.place() != place {
            self.visit(found_by, now, &mut out);
        }
        self.note_on_screen(&on_view, &mut out);
        out
    }

    /// Asks for what the state calls for now and was not asked for yet.
    fn compare(&mut self, now: Instant, out: &mut Out) {
        if let Some(server) = self.servers.active_mut() {
            server.work_out_models();
        }
        self.follow_side_chats(now, out);
        self.follow_git(out);
        self.follow_stashes();
        self.look_at_stashes(out);
        self.follow_panel_terminals();
        self.follow_files(now, out);
        self.follow_finishing();
        self.follow_left_unsaved();
        self.follow_leaving(now, out);
        self.follow_docker();
        self.follow_draft(out);
        self.follow_archive(out);
        self.follow_shown_workflows();
        self.follow_mac_app();
        // By the tabs that all the others leave.
        self.follow_beside(out);
        self.offer_returned(out);
        let thread = self.selected().cloned();
        let beside = self.on_screen.beside().thread().cloned();
        if let Some(server) = self.servers.active_mut() {
            server.follow(thread.as_ref(), beside.as_ref(), out);
        }
    }

    fn change(&mut self, input: Input, now: Instant) -> Out {
        match input {
            Input::Language(locale) => {
                self.window.speak(locale);
                let keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
                for key in keys {
                    if let Some(server) = self.servers.get_mut(&key) {
                        server.name_no_project(locale);
                    }
                }
            }
            Input::At(place, ask) => {
                let is_there = place == self.on_screen.stay();
                return if is_there {
                    self.ask(ask, now)
                } else {
                    Out::nothing()
                };
            }
            Input::Select(thread) => {
                let mut out = Out::nothing();
                self.select(thread, now, &mut out);
                return out;
            }
            // The query goes with the visit.
            Input::SelectFound { thread, query: _ } => {
                let mut out = Out::nothing();
                self.select(Some(thread), now, &mut out);
                return out;
            }
            Input::SelectUnlisted {
                thread,
                title,
                parent,
            } => {
                let mut out = Out::nothing();
                self.select(Some(thread), now, &mut out);
                if let Some(on) = self.on_screen.place_mut().thread_mut() {
                    on.call(title);
                }
                if self.selected_thread().is_none() {
                    self.on_screen.panels_mut().shown_mut().open_from(parent);
                }
                return out;
            }
            Input::Draft { project, carries } => {
                let mut out = Out::nothing();
                self.open_draft(project, carries, now, &mut out);
                return out;
            }
            Input::Set { thread, setting } => return self.set_of(thread, setting),
            Input::ModelOptions(options) => self.window.remember_options(options),
            Input::PickerOpened(picker) => self.window.picker_opened(picker),
            Input::PickerClosed(picker) => self.window.picker_closed(picker),
            Input::ThreadPanel { open } => {
                let mut out = Out::nothing();
                if open && !self.window.thread_panel_open() {
                    self.show_limits(now, &mut out);
                    self.reread_git();
                }
                self.window.open_thread_panel(open);
                return out;
            }
            Input::Starting(thread) => {
                let mut out = Out::nothing();
                self.on_screen.openings_mut().await_thread(thread);
                self.open_started(now, &mut out);
                return out;
            }
            Input::Launched { server, thread } => {
                self.thread_launched(&thread);
                // The rest is for a thread that opens where the user started it.
                if self.servers.active().map(Server::id) != Some(server) {
                    return Out::nothing();
                }
                let openings = self.on_screen.openings_mut();
                openings.await_thread(thread);
                // The work goes on in the new thread, so the old one is done.
                let settled = openings.end_move().map(settle_thread);
                let mut out = Out::nothing();
                self.open_started(now, &mut out);
                if let (Some(settle), Some(server)) = (settled, self.servers.active()) {
                    let (server, command) = (server.id(), Box::new(settle));
                    out.requests.push(Request::Dispatch { server, command });
                }
                return out;
            }
            Input::Moving { from, first } => self.on_screen.openings_mut().moves(from, first),
            Input::MessageRefused(message) => {
                self.on_screen.openings_mut().refuse(&message);
                self.on_screen.talks_mut().message_refused(&message);
                self.window.answers_left_mut().message_refused(&message);
                self.window.subagents_mut().refuse(&message);
                let mut out = Out::nothing();
                let taken = self.take_back(&message);
                out.reply = taken.map(Reply::TakenBack);
                return out;
            }
            Input::StartWithoutProject { carries } => {
                return self.start_without_project(carries, now);
            }
            Input::NoProjectMade(answer) => {
                let mut out = Out::nothing();
                let refusal = self.on_screen.openings_mut().take_no_project(answer);
                out.effects.extend(refusal.map(Effect::NoProjectRefused));
                self.open_draft_due(now, &mut out);
                return out;
            }
            Input::Send(command, origin) => {
                let mut out = Out::nothing();
                self.send(*command, origin, now, &mut out);
                return out;
            }
            Input::SendTo { server, command } => return self.send_to(&server, *command, now),
            Input::ChangeProject { server, change } => {
                let mut out = Out::nothing();
                match self.servers.get(&server) {
                    Some(server) => out.requests.push(Request::ChangeProject {
                        server: server.id(),
                        change,
                    }),
                    None => out.effects.push(Effect::ServerGone),
                }
                return out;
            }
            Input::Settle { threads, origin } => return self.settle(threads, origin, now),
            Input::Undo(time) => return self.undo(time, now),
            Input::RegenerateTitle { thread, origin } => {
                return self.regenerate_title(thread, origin);
            }
            Input::Sidebar(change) => return self.change_sidebar(change, now),
            Input::CommandAnswered {
                server,
                command,
                taken,
                time,
            } => {
                let mut out = Out::nothing();
                self.edit_answered(&command, taken.is_some());
                if taken.is_some() {
                    self.message_taken(&command);
                } else {
                    self.window.answers_left_mut().refused(&command);
                }
                // All else that waits for an answer is of the server on screen.
                if self.servers.active().map(Server::id) != Some(server) {
                    return out;
                }
                let deleted = self.awaited().deleted_by(&command).cloned();
                if let Some(thread) = deleted.filter(|_| taken.is_some()) {
                    self.on_screen.side_chats_mut().deleted(&thread);
                }
                let actions = self.on_screen.actions_mut();
                match (taken, self.servers.active()) {
                    (Some(sequence), Some(server)) => {
                        let (titles, leaving) = actions.taken(&command, sequence, server.shell());
                        out.effects.extend(titles);
                        if let Some(leaving) = leaving {
                            self.open_after(&leaving, time, now, &mut out);
                        }
                    }
                    (None, Some(_)) => out.refused = actions.refused(&command, now),
                    // Nothing waits where there is no server.
                    (_, None) => {}
                }
                if taken.is_none() {
                    self.on_screen.talks_mut().refused(&command, &mut out);
                }
                return out;
            }
            Input::Pages(change) => return self.change_pages(change),
            Input::SettingsPage(change) => return self.change_settings(change),
            Input::ArchiveRead(answer) => self.archive_came(answer),
            Input::Locked(lock) => {
                let mut out = Out::nothing();
                self.lock(lock, &mut out);
                return out;
            }
            Input::ServerFollowed { key, id, token } => {
                let mut out = Out::nothing();
                self.rebind_saves(&key, id);
                self.end_forms_of(&key, &mut out);
                if let Some(before) = self.servers.get(&key).map(Server::id) {
                    self.window.answers_left_mut().lose(before);
                }
                self.servers.insert(key, Server::new(id, token));
                return out;
            }
            Input::ServerDropped(key) => {
                let mut out = Out::nothing();
                if let Some(server) = self.servers.get(&key).map(Server::id) {
                    self.finish_writes(server, now, &mut out);
                    self.window.answers_left_mut().lose(server);
                }
                self.end_forms_of(&key, &mut out);
                let was_on_screen = self.servers.is_active(&key);
                self.servers.remove(&key);
                if was_on_screen {
                    self.search_messages(now);
                    out.effects.push(Effect::ServerCame);
                }
                self.close_without_servers();
                self.drop_install(&key);
                self.give_back(key, Unsent::Disconnected, &mut out);
                return out;
            }
            Input::ServerShown(key) => {
                let mut out = Out::nothing();
                self.servers.activate(&key);
                self.note_stashes_may_show();
                self.search_messages(now);
                out.effects.push(Effect::ServerCame);
                return out;
            }
            Input::ServerLeft => {
                let mut out = Out::nothing();
                self.select(None, now, &mut out);
                self.save_all_left(now, &mut out);
                // No tab shows a file now.
                self.window.file_saves_mut().forget_all();
                self.stop_search_if(|_| true, &mut out);
                if let Some(server) = self.servers.active_mut() {
                    server.reads_mut().give_up();
                }
                self.end_side_chat(SideChatEnd::Left, &mut out);
                self.show_beside(Beside::Nothing, &mut out);
                self.leave_page_behind();
                self.let_go_of_workflows(&mut out);
                // No thread showed yet.
                let opens = self.window.panel_at_launch().is_some();
                let opens = opens && self.panel().tabs().is_shown();
                let server = self.servers.active().map(Server::id);
                let left = self.window.answers_left_mut();
                self.on_screen.go(Place::Nothing, Keeps { left, server });
                self.on_screen = OnScreen::new();
                self.devices_moved();
                if opens {
                    self.open_empty_panel();
                }
                return out;
            }
            Input::Linked { server, link } => {
                let on_screen = self.servers.active().map(Server::id) == Some(server);
                let starts_over = on_screen && link == Link::Connecting;
                if link == Link::Connecting {
                    self.window.answers_left_mut().lose(server);
                }
                let followed = self.server_mut(server);
                let mut out = Out::of(followed.is_some_and(|server| server.set_link(link)));
                if starts_over {
                    self.on_screen.talks_mut().start_over();
                    for pane in [Pane::Main, Pane::Beside] {
                        self.look_at_edit(pane, &mut out);
                    }
                }
                return out;
            }
            Input::Shell {
                server: id,
                item,
                time,
            } => {
                let locale = self.window.locale();
                let of_projects = is_of_projects(&item);
                let Some(key) = self.key_of(id).cloned() else {
                    return Out::nothing();
                };
                let Some(server) = self.servers.get_mut(&key) else {
                    return Out::nothing();
                };
                let mut out = server.take_shell(item, locale);
                out.tell(&key, server.news_of_threads(now, time));
                server.news_of_steps(&key, self.window.muted().get(), &mut out);
                for moved in &out.moved {
                    let project = ServerProject::new(key.clone(), moved.project.clone());
                    self.on_screen.folder_changed(&project);
                }
                if self.servers.is_active(&key) {
                    // Before the trees let go of the files of the folder that is gone.
                    for moved in &out.moved {
                        self.close_files_in(&moved.old);
                        self.on_screen.talks_mut().folder_changed(&moved.old);
                    }
                    self.follow_rows(now, &mut out);
                    self.prune_picked();
                    if out.changed {
                        self.drop_gone_panels(&mut out);
                    }
                    self.subagents_listed();
                    self.note_stashes_may_show();
                    if out.changed && of_projects {
                        self.read_library_of(&key, &mut out);
                    }
                }
                if out.changed {
                    self.drop_cards_of_gone_threads(&key);
                }
                self.claude_runs_changed(id, now, time, &mut out);
                self.look_for_started(&key, &mut out);
                return out;
            }
            Input::Config {
                server: id,
                config,
                time,
            } => {
                let mut out = Out::nothing();
                let locale = self.window.locale();
                if let Some((key, server)) = self.keyed_mut(id) {
                    server.take_config(*config, locale);
                    self.workflows_configured(&key, &mut out);
                }
                self.limits_came(id, now, time, &mut out);
                self.settle_install(&mut out);
                return out;
            }
            Input::Providers {
                server: id,
                providers,
                time,
            } => {
                let mut out = Out::nothing();
                if let Some(server) = self.server_mut(id) {
                    server.take_providers(providers);
                }
                self.limits_came(id, now, time, &mut out);
                self.settle_install(&mut out);
                return out;
            }
            Input::Settings { server, settings } => {
                if let Some(server) = self.server_mut(server) {
                    server.take_settings(*settings);
                }
            }
            Input::Limits(change) => return self.change_limits(change, now),
            Input::Accounts { change, time } => return self.change_accounts(change, now, time),
            Input::ClaudeSetup(change) => return self.change_claude_setup(change),
            Input::SetupTerminal { terminal, says } => {
                return self.setup_terminal_says(terminal, says, now);
            }
            Input::GoogleSeen(account) => return self.google_seen(account),
            Input::ScheduledTasks { server, tasks } => {
                if let Some(server) = self.server_mut(server) {
                    server.schedule(tasks);
                }
            }
            Input::Workflows(change) => return self.change_workflows(change),
            Input::Muted(muted) => {
                let mut out = Out::nothing();
                self.mute(muted, &mut out);
                return out;
            }
            Input::Unseen(alerts) => self.window.set_unseen(alerts),
            Input::ProviderSetup {
                server: id,
                instance,
                progress,
            } => {
                let mut out = Out::nothing();
                if let Some(server) = self.server_mut(id)
                    && server.take_setup(instance.clone(), progress)
                {
                    out.requests.push(Request::CheckProviders {
                        server: id,
                        instance: Some(instance.clone()),
                    });
                }
                self.settle_held(id, &instance, &mut out);
                return out;
            }
            Input::CheckProvider { instance, input } => {
                let mut out = Out::nothing();
                if let Some(server) = self.servers.active_mut()
                    && let Some(ticket) = server.check(instance.clone())
                {
                    out.requests.push(Request::CheckProvider {
                        server: server.id(),
                        instance,
                        input,
                        ticket,
                    });
                }
                return out;
            }
            Input::ProviderChecked {
                server,
                instance,
                answer,
            } => {
                let server = self.server_mut(server);
                let result = server.and_then(|server| server.end_check(&instance, answer));
                if let Some(Err(reason)) = result {
                    self.on_screen.fail(Some(reason.into()));
                }
            }
            Input::CheckProviders(instance) => {
                let mut out = Out::nothing();
                if let Some(server) = self.servers.active() {
                    self.on_screen.check_providers(true);
                    let server = server.id();
                    out.requests
                        .push(Request::CheckProviders { server, instance });
                }
                return out;
            }
            Input::ProvidersChecked(result) => {
                self.on_screen.check_providers(false);
                if let Err(reason) = result {
                    self.on_screen.fail(Some(reason.into()));
                }
            }
            Input::Starred(change) => {
                if let Some(server) = self.servers.active_mut() {
                    server.star(&change);
                }
            }
            Input::ConnectForm(step) => self.window.step_form(step),
            Input::OpenAttachment {
                attachment,
                opening,
            } => {
                let mut out = Out::nothing();
                if let Some(server) = self.servers.active() {
                    self.window.open_file(attachment.clone(), opening);
                    let server = server.id();
                    out.requests
                        .push(Request::LoadAttachment { server, attachment });
                }
                return out;
            }
            Input::AttachmentCame(attachment) => {
                let mut out = Out::nothing();
                out.reply = self.window.file_came(&attachment).map(Reply::Opening);
                return out;
            }
            Input::Terminals(change) => return self.change_terminals(change),
            Input::Panel(change) => return self.change_panels(change, now),
            Input::Subagents(change) => return self.change_subagents(change),
            Input::SideChats(change) => return self.change_side_chats(change, now),
            Input::Talk(change) => return self.change_talk(change, now),
            Input::Devices(change) => return self.change_devices(change, now),
            Input::BrowsersFollowed(server) => self.browsers_followed(server),
            Input::CloseTabPress(press) => self.window.press_close_tab(press),
            Input::Git(change) => return self.change_git(change, now),
            Input::Saves(change) => return self.change_saves(change, now),
            Input::Leave(change) => return self.change_leaving(change, now),
            Input::Files(change) => return self.change_files(change, now),
            Input::Failed(failure) => self.on_screen.fail(Some(failure)),
            Input::FailureGone => self.on_screen.fail(None),
            Input::Notice(notice) => self.window.say(notice),
            Input::LeftUnsaved(change) => self.change_left_unsaved(change),
            Input::Activated(active) => {
                self.window.activate(active);
                if active {
                    // Work outside tern shows, such as a commit in a terminal.
                    self.reread_git();
                }
            }
            Input::Counts(counts) => self.window.count(counts),
            Input::ShowsResources(show) => self.window.show_resources(show),
            Input::Watched { id, said } => {
                if let Some(link) = self.on_screen.on_link_mut() {
                    link.watches_mut().take(id, said);
                }
            }
            Input::UpdateEnded(time) => {
                self.show_drawer();
                self.show_panel_terminal();
                self.follow_limit_notices(now, time);
                let mut out = self.follow_watches();
                self.tell_browsers(&mut out);
                self.follow_visit(now, &mut out);
                self.read_listed_branches(now, &mut out);
                return out;
            }
            Input::Woke(time) => {
                let mut out = Out::nothing();
                self.window.pass(now);
                self.on_screen.actions_mut().end_undos(now);
                self.on_screen.git_mut().end_report(now);
                self.save_paused(now, &mut out);
                self.end_late_writes(now);
                self.end_late_side_chat(now, &mut out);
                self.ask_messages(now, &mut out);
                self.end_device_waits(now);
                self.on_screen.talks_mut().end_limits(now, time);
                self.on_screen.talks_mut().end_choices(now, &mut out);
                let servers: Vec<ServerId> = self.open().connected;
                for server in servers {
                    if let Some((key, followed)) = self.keyed_mut(server)
                        && let Some(news) = followed.news_held(now, time)
                    {
                        out.tell(&key, news);
                    }
                    self.wake_limits(server, now, time, &mut out);
                }
                self.wake_accounts(now, time, &mut out);
                let on = self.on_screen.place_mut().thread_mut();
                if on.is_some_and(|on| on.end_wait(now)) {
                    self.visit(None, now, &mut out);
                }
                return out;
            }
        }
        Out::nothing()
    }

    /// Goes to `thread`, unless the window is there. A thread also takes the place of a page
    /// that is over it.
    fn select(&mut self, thread: Option<ThreadId>, now: Instant, out: &mut Out) {
        if thread.is_some() {
            self.leave_page(out);
        }
        if !self.on_screen.place().is_at(thread.as_ref()) {
            let on = thread.map(|thread| Place::Thread(OnThread::new(thread)));
            self.go(on.unwrap_or(Place::Nothing), now, out);
            out.effects.push(Effect::Moved);
        }
    }

    fn open_draft(&mut self, project: ProjectId, carries: bool, now: Instant, out: &mut Out) {
        let server = self.servers.active();
        let lists = |server: &Server| server.shell().projects.iter().any(|row| row.id == project);
        if !server.is_some_and(lists) {
            return;
        }
        let chosen = self.chosen().filter(|_| carries).cloned();
        let from = self.draft_place(Pane::Main);
        self.leave_page(out);
        // What is on screen is left for the new thread, not taken along to it.
        if !self.on_screen.place().is_at(None) {
            self.go(Place::Nothing, now, out);
        }
        let draft = Draft::new(project, chosen.unwrap_or_default());
        self.go(Place::Draft(draft), now, out);
        // Begun again, the same one no longer shows what it sent.
        self.on_screen.talks_mut().of_mut(Pane::Main).launching = None;
        if carries {
            self.carry_draft(from);
        }
        out.effects.push(Effect::Moved);
    }

    fn ask(&mut self, ask: Ask, now: Instant) -> Out {
        let origin = Origin::Conversation;
        let mut out = Out::nothing();
        match ask {
            Ask::ToggleSettle => {
                let thread = self.selected_thread();
                let Some((thread, settled)) = thread.map(|row| (row.id.clone(), is_settled(row)))
                else {
                    return out;
                };
                if !settled {
                    return self.settle(vec![thread], origin, now);
                }
                self.on_screen.fail(None);
                self.send(unsettle_thread(thread), origin, now, &mut out);
            }
            Ask::TogglePin => {
                let (Some(row), Some(server)) = (self.selected_thread(), self.servers.active())
                else {
                    return out;
                };
                let thread = row.id.clone();
                let command = match row.pinned_at {
                    Some(_) => unpin_thread(thread),
                    None => pin_thread(thread, pin_order::top_key(server.shell())),
                };
                self.send(command, origin, now, &mut out);
            }
            Ask::RegenerateTitle => {
                if let Some(thread) = self.selected().cloned() {
                    return self.regenerate_title(thread, origin);
                }
            }
            Ask::StartOn(setting) => self.start_on(setting),
            Ask::FoldAgents(fold) => {
                if let Some(on) = self.on_screen.place_mut().thread_mut() {
                    on.fold_agents(fold);
                }
            }
            Ask::Terminals(ask) => return self.ask_of_terminals(ask),
            Ask::Git(ask) => return self.ask_of_git(ask),
        }
        out
    }

    /// Has the server on screen do `command`, unless the same waits for its answer.
    /// Gives the id of the command whose answer says how it went, or `None` without a
    /// server.
    fn send(
        &mut self,
        command: Command,
        origin: Origin,
        now: Instant,
        out: &mut Out,
    ) -> Option<CommandId> {
        let server = self.servers.active()?;
        let (id, command) = self.on_screen.send(command, origin, server.shell(), now);
        out.requests
            .extend(command.map(|command| Request::Dispatch {
                server: server.id(),
                command: Box::new(command),
            }));
        Some(id)
    }

    /// Has `server` do `command`, which the user asked for in the sidebar. What is not on
    /// screen takes it all the same, with nothing to undo or to go on to.
    fn send_to(&mut self, server: &ServerKey, command: Command, now: Instant) -> Out {
        let mut out = Out::nothing();
        let Some(followed) = self.servers.get(server) else {
            out.effects.push(Effect::ServerGone);
            return out;
        };
        let id = followed.id();
        // What the footer says is about an earlier command.
        self.on_screen.fail(None);
        if self.servers.is_active(server) {
            self.send(command, Origin::Sidebar, now, &mut out);
        } else {
            out.requests.push(Request::Dispatch {
                server: id,
                command: Box::new(command),
            });
        }
        out
    }

    fn settle(&mut self, threads: Vec<ThreadId>, origin: Origin, now: Instant) -> Out {
        let mut out = Out::nothing();
        if self.servers.active().is_none() {
            return out;
        }
        self.on_screen.fail(None);
        let mut settles = Vec::with_capacity(threads.len());
        for thread in threads {
            let settle = settle_thread(thread.clone());
            let command = self.send(settle, origin, now, &mut out);
            settles.extend(command.map(|command| (command, thread)));
        }
        let open = self.selected_thread();
        if let Some(leaving) = open.and_then(|open| Leaving::new(open, settles)) {
            self.on_screen.actions_mut().leave(leaving);
        }
        out
    }

    fn undo(&mut self, time: Timestamp, now: Instant) -> Out {
        let undo = self.servers.active().and_then(|server| {
            let undo = self.on_screen.actions_mut().undo(server.shell(), time)?;
            Some((server.id(), undo))
        });
        let Some((server, Undo { commands, reopen })) = undo else {
            return Out::nothing();
        };
        self.on_screen.fail(None);
        let mut out = Out::nothing();
        if let Some(thread) = reopen {
            self.on_screen.openings_mut().await_thread(thread);
            self.open_started(now, &mut out);
        }
        let commands = commands.into_iter().map(Box::new);
        out.requests
            .extend(commands.map(|command| Request::Dispatch { server, command }));
        out
    }

    fn regenerate_title(&mut self, thread: ThreadId, origin: Origin) -> Out {
        let mut out = Out::nothing();
        if let Some(server) = self.servers.active() {
            let actions = self.on_screen.actions_mut();
            if let Some(command) = actions.ask_title(thread, origin, server.shell()) {
                self.on_screen.fail(None);
                let (server, command) = (server.id(), Box::new(command));
                out.requests.push(Request::Dispatch { server, command });
                // What it says may be of an earlier title.
                self.window.say(None);
            }
        }
        out
    }

    /// Opens the thread that the server on screen started, once that lists it, and says
    /// whether it did.
    fn open_started(&mut self, now: Instant, out: &mut Out) -> bool {
        let Some(server) = self.servers.active() else {
            return false;
        };
        let due = self.on_screen.openings_mut().thread_due(server.shell());
        let opens = due.is_some();
        if opens {
            self.select(due, now, out);
        }
        opens
    }

    fn start_without_project(&mut self, carries: bool, now: Instant) -> Out {
        let mut out = Out::nothing();
        let Some(server) = self.servers.active() else {
            return out;
        };
        if let Some(project) = server.no_project() {
            let project = project.id.clone();
            self.open_draft(project, carries, now, &mut out);
            return out;
        }
        let from = self.on_screen.place().name();
        let ticket = self.on_screen.openings_mut().ask_no_project(from, carries);
        self.on_screen.fail(None);
        let server = server.id();
        out.requests.push(Request::MakeNoProject { server, ticket });
        out
    }

    /// Opens the new thread that waits for the No project, if it is due, and says whether it
    /// did.
    fn open_draft_due(&mut self, now: Instant, out: &mut Out) -> bool {
        let Some(server) = self.servers.active() else {
            return false;
        };
        let at = self.on_screen.place().name();
        let openings = self.on_screen.openings_mut();
        let Some((project, carries)) = openings.draft_due(server.shell(), &at) else {
            return false;
        };
        self.open_draft(project, carries, now, out);
        true
    }

    /// Goes where the rows of the server on screen lead, in this order. A thread that was
    /// started opens first: a new thread that waited since before must not open over it. A
    /// thread that is not listed is gone and left, unless it was opened as one that the lists
    /// may leave out. The titles that ended with them say so last.
    fn follow_rows(&mut self, now: Instant, out: &mut Out) {
        let opened = self.open_started(now, out);
        let opened = self.open_draft_due(now, out) || opened;
        if !opened
            && self.selected().is_some()
            && self.selected_thread().is_none()
            && self.unlisted_title().is_none()
        {
            self.select(None, now, out);
        }
        if let Some(server) = self.servers.active() {
            let ended = self.on_screen.actions_mut().end_titles(server.shell());
            out.effects.extend(ended);
        }
    }

    /// Whether this is the server on screen.
    fn on_screen_is(&self, id: ServerId) -> bool {
        self.servers
            .active()
            .is_some_and(|server| server.id() == id)
    }

    /// Whether something waits for the update of the window to end
    /// ([`Input::UpdateEnded`]).
    pub fn lags(&self) -> bool {
        self.watches_lag()
            || self.panel_terminal_lags()
            || self.browsers_lag()
            || self.drawer_lags()
            || self.visit_lags()
            || self.limits_lag()
            || self.listed_branches_lag()
    }

    /// `None` for one the window no longer follows, whose last news came late.
    fn server_mut(&mut self, id: ServerId) -> Option<&mut Server> {
        self.keyed_mut(id).map(|(_, server)| server)
    }

    fn keyed_mut(&mut self, id: ServerId) -> Option<(ServerKey, &mut Server)> {
        let key = self.key_of(id)?.clone();
        let server = self.servers.get_mut(&key)?;
        Some((key, server))
    }

    /// Which server this one following of it is of, while it lasts.
    pub fn key_of(&self, id: ServerId) -> Option<&ServerKey> {
        let mut servers = self.servers.iter();
        servers
            .find(|(_, server)| server.id() == id)
            .map(|(key, _)| key)
    }

    /// Which picker of the main composer is open, if one is.
    pub fn open_picker(&self) -> Option<Picker> {
        self.window.open_picker()
    }

    /// Whether the thread panel is open. It shows only where there is a thread it can be
    /// about.
    pub fn thread_panel_open(&self) -> bool {
        self.window.thread_panel_open()
    }

    /// Whether the user has the thread panel show how much the thread uses, as the window told
    /// it last.
    pub fn shows_resources(&self) -> bool {
        self.window.shows_resources()
    }

    /// How the press of the shortcut that closes the panel's tab stands.
    pub fn close_tab_press(&self) -> Press {
        self.window.close_tab_press()
    }

    /// How much of the subagents of the thread on screen the thread panel shows.
    pub fn agents_fold(&self) -> Option<&SubagentsFold> {
        self.on_screen.place().thread().map(OnThread::agents_fold)
    }

    /// The options the user last chose for each model.
    pub fn model_options(&self) -> &RememberedOptions {
        self.window.model_options()
    }

    pub fn servers(&self) -> &Servers<Server> {
        &self.servers
    }

    /// What has to exist now.
    pub fn open(&self) -> Open {
        let servers = || self.servers.iter().map(|(_, server)| server);
        Open {
            connected: servers().map(Server::id).collect(),
            finishing: self.finishing().collect(),
            terminals: servers()
                .flat_map(|server| server.shown_terminals().ids())
                .collect(),
            setup_terminals: self.open_setup_terminals(),
            watches: self
                .on_screen
                .on_link()
                .iter()
                .flat_map(|link| link.watches().ids())
                .collect(),
            awake: self.window.claude().awaits_reset(),
            panels: self
                .panels()
                .map(|(_, panel)| OpenPanel {
                    slot: panel.slot(),
                    files: panel.files().ids().collect(),
                    trees: panel.files_tabs().iter().map(|tab| tab.id()).collect(),
                    browsers: panel.browsers().ids().collect(),
                    device_list: panel.tabs().contains(&LIST),
                })
                .collect(),
            devices: self.drawn_devices(),
            screen_window: self.screen_window(),
            mac_app: self.mirrors_mac_app(),
            docker: self.on_screen.docker(),
            layers: self.layers().collect(),
            workflows: self.workflows_page(),
            talks: self.open_talks(),
        }
    }

    /// What the views are to draw now.
    pub fn shown(&self) -> Shown {
        let (controls, folders) = (self.shown_controls(), self.folders());
        let [_, beside] = folders;
        Shown {
            half_minutes: self.window.clock().half_minutes(),
            toolbar: self.toolbar().map(|toolbar| (self.place(), toolbar)),
            context: self.context_usage().cloned(),
            talks: self.shown_talks(folders),
            commands: self.commands(&controls, folders),
            controls,
            beside: self.beside_in(beside),
            accounts: self.shown_accounts(),
            adding: self.shown_adding(),
            installing: self.shown_install(),
            providers: self.servers.active().map(Server::providers_as_of),
            trees: self.trees(),
            tools: self.shown_tools(),
            docker: self.shown_docker(),
            archive: self.shown_archive(),
            settings: self.settings_page().cloned(),
            workflows: self.shown_workflows(),
            step_agent: self.step_agent(),
            scheduled: self.servers.active().map(Server::scheduled_as_of),
            task_choices: self.task_choices_as_of(),
            seen: match self.window.active() {
                true => self.alerts_on_screen(),
                false => Vec::new(),
            },
        }
    }

    fn task_choices_as_of(&self) -> Option<TaskChoicesAsOf> {
        let options = self.window.options_as_of();
        Some(self.servers.active()?.task_choices_as_of(options))
    }

    /// When to look again. It takes no `now`, so that no time can depend on it.
    pub fn wakes(&self) -> Wakes {
        let working = self.servers.iter().any(|(_, server)| server.is_working());
        let working = working || self.says_it_works();
        let news = self.servers.iter().filter_map(|(_, server)| server.wakes());
        Wakes {
            clock: self.window.clock().ends(working),
            news: news.min(),
            visit: self
                .on_screen
                .place()
                .thread()
                .and_then(OnThread::visit_due),
            undo: self.on_screen.actions().undo_ends(),
            git_report: self.on_screen.git().report_ends(),
            limits: self
                .servers
                .iter()
                .filter_map(|(_, server)| server.limits_wake())
                .min(),
            accounts: self.window.claude().wakes(),
            save: self.file_saves().writers().filter_map(Writer::due).min(),
            finishing: self.finishing_until(),
            leaving: self.window.leaving().until(),
            file_notice: self.file_notice().map(FileNotice::until),
            side_chat: self.on_screen.side_chats().until(),
            limit_notice: self.on_screen.talks().limit_changes(),
            choice: self.on_screen.talks().choice_ends(),
            search: self.on_screen.sidebar().asks_at(),
            device: self.window.screens().waits_until(),
        }
    }

    /// What a view that draws now asks by, of what is on screen ([`Input::At`]).
    pub fn place(&self) -> PlaceId {
        self.on_screen.stay()
    }

    /// The thread on screen, of the server on screen.
    pub fn selected(&self) -> Option<&ThreadId> {
        self.on_screen.place().thread().map(OnThread::id)
    }

    /// Its row, while the server lists it.
    pub fn selected_thread(&self) -> Option<&ThreadShell> {
        self.row(self.selected()?)
    }

    /// The row of `thread`, while the server on screen lists it.
    fn row(&self, thread: &ThreadId) -> Option<&ThreadShell> {
        self.servers.active()?.thread(thread)
    }

    /// The models that the server on screen can run a thread on.
    pub fn models(&self) -> &[ModelChoice] {
        let models = self.servers.active().and_then(Server::models);
        models.map_or(&[], Models::choices)
    }

    /// The title of the thread on screen, if it was opened as one that the lists may
    /// leave out.
    pub fn unlisted_title(&self) -> Option<&str> {
        self.on_screen.place().thread()?.unlisted_title()
    }

    /// The project the new thread on screen would start in.
    pub fn draft(&self) -> Option<&ProjectId> {
        self.on_screen.place().draft().map(Draft::project)
    }

    /// Whether a new thread waits for the server on screen to make its No project.
    pub fn awaits_no_project(&self) -> bool {
        self.on_screen.openings().awaits_no_project()
    }

    /// Whether the server on screen checks its providers for the notice above a
    /// composer.
    pub fn checks_providers(&self) -> bool {
        self.on_screen.checks_providers()
    }

    /// The actions on threads that wait for the server on screen to answer.
    pub fn awaited(&self) -> &Awaited {
        self.on_screen.actions().awaited()
    }

    /// The latest action that can be undone, and to how many threads in a row it was
    /// done.
    pub fn undo_notice(&self) -> Option<(Action, usize)> {
        self.on_screen.actions().undo_notice()
    }

    /// Whether the server on screen was asked for a title for `thread` and has not
    /// said how that went.
    pub fn asks_title(&self, thread: &ThreadId) -> bool {
        self.on_screen.actions().asks_title(thread)
    }

    pub fn connect_form(&self) -> &Form {
        self.window.connect_form()
    }

    /// What failed last, until the user goes on or to another server.
    pub fn failure(&self) -> Option<&Failure> {
        self.on_screen.failure()
    }

    /// What the footer says besides.
    pub fn notice(&self) -> Option<&Notice> {
        self.window.notice()
    }

    /// The language the window was last told to show.
    pub fn locale(&self) -> Locale {
        self.window.locale()
    }

    /// Whether the window is the one the user works in.
    pub fn window_active(&self) -> bool {
        self.window.active()
    }

    /// What the window last told that counts the seconds.
    pub fn counts(&self) -> Counts {
        self.window.clock().counts()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const HALF_SECOND: Duration = Duration::from_millis(500);
    const TIME: Timestamp = Timestamp::UNIX_EPOCH;
    const NOTHING: Counts = Counts {
        limits: false,
        agents: false,
    };
    /// Each thing alone that has the clock go by the second.
    const EACH: [Counts; 2] = [
        Counts {
            limits: true,
            ..NOTHING
        },
        Counts {
            agents: true,
            ..NOTHING
        },
    ];

    /// A state, and when it began.
    fn state() -> (State, Instant) {
        let now = Instant::now();
        (State::new(Launch::plain(), now), now)
    }

    #[test]
    fn the_window_keeps_its_language_until_another_is_chosen() {
        let now = Instant::now();
        let mut state = State::new(
            Launch {
                locale: Locale::Korean,
                ..Launch::plain()
            },
            now,
        );
        assert_eq!(state.locale(), Locale::Korean);
        state.apply(Input::Language(Locale::English), now);
        assert_eq!(state.locale(), Locale::English);
    }

    #[test]
    fn the_window_is_active_as_it_was_last_told() {
        let now = Instant::now();
        let mut state = State::new(
            Launch {
                active: false,
                ..Launch::plain()
            },
            now,
        );
        assert!(!state.window_active());
        for active in [true, true, false] {
            state.apply(Input::Activated(active), now);
            assert_eq!(state.window_active(), active);
        }
    }

    #[test]
    fn the_clock_goes_by_the_second_only_while_something_counts_them() {
        let second = Duration::from_secs(1);
        for counts in EACH {
            let (mut state, began) = state();
            assert_eq!(state.wakes().earliest(), began + second * 30);
            // The seconds that nothing counted ended unseen. Beginning to count draws
            // once at once, and from then on at the end of each.
            let counted = began + second * 4 + HALF_SECOND;
            state.apply(Input::Counts(counts), counted);
            assert!(state.wakes().earliest() <= counted, "{counts:?}");
            state.apply(Input::Woke(TIME), counted);
            for seconds in 5..8 {
                let end = began + second * seconds;
                assert_eq!(state.wakes().earliest(), end, "{counts:?}");
                state.apply(Input::Woke(TIME), end);
            }
            state.apply(Input::Counts(NOTHING), began + second * 8);
            assert_eq!(state.wakes().earliest(), began + second * 30, "{counts:?}");
        }
    }

    // The window draws nothing for some inputs, so one that comes as a second is over
    // must leave the wake that draws it.
    #[test]
    fn other_inputs_neither_end_a_second_nor_put_its_wake_off() {
        let (mut state, began) = state();
        let [limits, _] = EACH;
        state.apply(Input::Counts(limits), began);
        let mut woke = Vec::new();
        for half_seconds in 1..=60 {
            let now = began + HALF_SECOND * half_seconds;
            let end = state.wakes().earliest();
            state.apply(Input::UpdateEnded(Timestamp::UNIX_EPOCH), now);
            assert_eq!(state.wakes().earliest(), end);
            // Awake a little late, as a busy window is.
            if end <= now {
                state.apply(Input::Woke(TIME), now + HALF_SECOND / 10);
                woke.push(end);
                assert!(state.wakes().earliest() > now, "it wakes once for each");
            }
        }
        let seconds = (1..=30).map(|second| began + Duration::from_secs(second));
        assert_eq!(woke, seconds.collect::<Vec<_>>());
        // The half minute ended in time among them.
        assert_eq!(state.shown().half_minutes, 1);
    }

    #[test]
    fn the_times_ago_are_drawn_once_after_the_computer_slept() {
        let (mut state, began) = state();
        let drawn = state.shown();
        let half_minute = Duration::from_secs(30);
        state.apply(Input::Woke(TIME), began + half_minute - HALF_SECOND);
        assert_eq!(state.shown(), drawn);
        state.apply(Input::Woke(TIME), began + half_minute * 100 + HALF_SECOND);
        let drawn = state.shown();
        assert_eq!(drawn.half_minutes, 1);
        assert_eq!(state.wakes().earliest(), began + half_minute * 101);
    }

    #[test]
    fn a_failure_stays_until_the_user_goes_on_or_to_another_server() {
        let failure = |reason: &str| Input::Failed(reason.into());
        for ends in [Input::FailureGone, Input::ServerLeft] {
            // There is no server yet.
            let (mut state, now) = state();
            state.apply(failure("one"), now);
            state.apply(failure("two"), now);
            state.apply(Input::Activated(false), now);
            assert_eq!(state.failure(), Some(&"two".into()));
            state.apply(ends, now);
            assert_eq!(state.failure(), None);
        }
    }
}
