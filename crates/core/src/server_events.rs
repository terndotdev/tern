//! How the connection to a server stands, and what a server says over it, apart
//! from the connection it came over. `tern-backend`'s `Backend` follows it, and a
//! browser, which has a connection of its own, says it by the same words.

use tern_protocol::coordination::CoordinationItem;
use tern_protocol::diff::TurnDiff;
use tern_protocol::git::ActionProgressEvent;
use tern_protocol::ids::{CommandId, MessageId, ThreadId, TurnItemId, WorkflowRunId};
use tern_protocol::project::{
    ReadFileError, ReadFileResult, SearchContentsResult, SearchEntriesResult,
};
use tern_protocol::provider_setup::{AuthState, InstallState};
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::server::{ConfigStreamEvent, ServerConfig, ServerProvider, ServerSettings};
use tern_protocol::shell::ShellStreamItem;
use tern_protocol::thread::{
    CommandOutputFrame, PromptSuggestion, ThreadHistoryPage, ThreadStreamItem, TurnItem,
};
use tern_protocol::usage_limits::ConsumeResetCreditResult;
use tern_protocol::vcs::VcsStatus;
use tern_protocol::workflow::{
    WorkflowDefinitionsSnapshot, WorkflowRunDetail, WorkflowRunsSnapshot, WorkflowTriggersSnapshot,
};

use crate::command::{NotSent, Refused};
use crate::{RpcError, Unique};

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    /// The connection is down, with the reason. The backend keeps retrying.
    Disconnected(String),
    /// The server refused the session token. Retrying would not help, so the
    /// backend stops.
    Unauthorized,
    /// The server is on another computer and its address is not encrypted, so
    /// tern does not dial it. Only another address would help.
    Unencrypted,
}

/// What a server says over its connection: what it streams, and what it answered to what it
/// was asked.
#[derive(Debug)]
pub enum Event {
    Status(ConnectionStatus),
    Shell(ShellStreamItem),
    /// An item of the open thread's stream. Items of a thread the UI has since
    /// left can still be on their way, so each names its thread.
    Thread(ThreadId, ThreadStreamItem),
    /// The open thread's stream ended, with the reason, while the connection
    /// itself is still up.
    ThreadClosed(ThreadId, String),
    /// The server refused a request that was not a message, with what it was
    /// meant to do, for which thread, and the reason.
    CommandFailed(Refused, String),
    /// The server took this command, as the shell's change with this
    /// sequence, which can come before this or after it. One it refused comes
    /// as [`Event::CommandFailed`], or a message as [`Event::SendFailed`].
    CommandTaken(CommandId, u64),
    /// A message was not sent to its thread, or to the one it starts, with
    /// the reason.
    SendFailed(MessageId, ThreadId, NotSent),
    /// The server started this thread.
    Launched(ThreadId),
    /// What the server can run, sent first on each connection.
    Config(ServerConfig),
    /// The server's providers, as it checked them again, with their usage
    /// limits.
    Providers(Vec<ServerProvider>),
    /// A refresh of the usage limits ended, or why it failed. The limits
    /// themselves arrive as [`Event::Providers`].
    LimitsRefreshed(Result<(), String>),
    /// A check of the providers ended, or why it failed. What it found
    /// arrives as [`Event::Providers`].
    ProvidersRefreshed(Result<(), String>),
    /// What redeeming a reset credit did, or why it failed.
    ResetCreditUsed(Result<ConsumeResetCreditResult, String>),
    /// The server's settings after tern changed them.
    Settings(ServerSettings),
    /// Where a provider instance's sign-in through the server is, each
    /// time it changes.
    ProviderAuth(String, AuthState),
    /// Where the server's install of a provider instance's runtime is, each
    /// time it changes.
    ProviderInstall(String, InstallState),
    /// The provider's guess at the next prompt for a thread, or `None` when
    /// it has none.
    PromptSuggestion(ThreadId, Option<PromptSuggestion>),
    /// A turn item fetched whole, with the bodies the stream leaves out.
    TurnItem(ThreadId, Box<TurnItem>),
    /// A file the server read, with the line the link named, or why it could
    /// not.
    FileRead {
        /// The folder it was read from.
        cwd: String,
        path: String,
        line: Option<u32>,
        result: Result<ReadFileResult, ReadFileError>,
    },
    /// What the server found for a message search, with the query it ran.
    /// A search that failed finds nothing.
    SearchResults(String, Vec<ThreadSearchMatch>),
    /// Output of a running command.
    CommandOutput(ThreadId, TurnItemId, CommandOutputFrame),
    /// The files of a folder that match a query, or why the search failed.
    Entries {
        cwd: String,
        query: String,
        result: Result<SearchEntriesResult, String>,
    },
    /// The lines of the files that match a text search, by the ticket it
    /// was sent with, or why the search failed.
    ContentsFound {
        ticket: Unique,
        result: Result<SearchContentsResult, RpcError>,
    },
    /// What a thread's runs changed between two turn counts, or why it did
    /// not load.
    TurnDiff {
        thread: ThreadId,
        range: (u64, u64),
        result: Result<TurnDiff, String>,
    },
    /// A folder's repository state, or why it could not be read.
    GitStatus {
        request: u64,
        cwd: String,
        local_only: bool,
        result: Result<VcsStatus, String>,
    },
    /// A step of a running Git action.
    GitProgress(ActionProgressEvent),
    /// A Git action's stream ended, with why it failed when the server
    /// refused it rather than reporting the failure as progress.
    GitActionEnded {
        action_id: String,
        error: Option<String>,
    },
    /// The branch checked out after a switch or a new branch, or why it
    /// failed. A switch the server does not name a branch for gives `None`.
    CheckedOut(Result<Option<String>, String>),
    /// The page of a thread's conversation before a cursor, or why it did not
    /// load.
    OlderPage {
        thread: ThreadId,
        cursor: String,
        result: Result<ThreadHistoryPage, String>,
    },
    /// The bytes of a stored attachment, such as an image a message carries,
    /// by its id, or why they did not load.
    AttachmentBytes(String, Result<Vec<u8>, String>),
    /// The bytes of a media file anywhere on the server's machine, by its
    /// path, or why they did not load.
    MediaBytes(String, Result<Vec<u8>, String>),
    /// Where the browser reads a media file anywhere on the server's
    /// machine, by its path: a signed URL that needs no token, or why the
    /// server would not sign one.
    MediaUrl(String, Result<String, String>),
    /// The server's scheduled tasks, whole, each time they change.
    ScheduledTasks(ScheduledTaskList),
    /// The server refused or ended the scheduled task stream, as one
    /// without scheduled tasks does.
    ScheduledTasksUnavailable,
    /// The server's workflow runs, the one the UI has open, or its definitions.
    Workflows(WorkflowEvent),
    /// The threads agents started, or what changed in them.
    Coordination(CoordinationEvent),
}

impl Event {
    /// What an item of the config stream says. `None` for a kind tern has no use for.
    pub fn of_config(item: ConfigStreamEvent) -> Option<Self> {
        Some(match item {
            ConfigStreamEvent::Snapshot { config } => Self::Config(*config),
            ConfigStreamEvent::ProviderStatuses { payload } => Self::Providers(payload.providers),
            ConfigStreamEvent::SettingsUpdated { payload } => Self::Settings(payload.settings),
            ConfigStreamEvent::Other => return None,
        })
    }
}

/// What a server that says it has them (`ServerConfig::supports_coordination`)
/// sends of the threads agents started. Another is not asked.
#[derive(Debug)]
pub enum CoordinationEvent {
    /// All of them first on each connection, then what changed.
    Item(CoordinationItem),
    /// The connection is up, but the server refused or ended the stream, or sent
    /// a change tern cannot read, so what came before is out of date.
    /// `Backend::follow_coordination` asks again.
    Failed(RpcError),
}

/// What a server that has workflows sends of them. One without any
/// (`ServerConfig::supports_workflows`) is not asked, so it sends nothing.
#[derive(Debug)]
pub enum WorkflowEvent {
    /// The runs and what they ask, whole: first on each connection, and again
    /// each time they change.
    Runs(Box<WorkflowRunsSnapshot>),
    /// The connection is up, but the server refused or ended the stream of
    /// the runs, or sent some tern cannot read, so the last ones are out of
    /// date. `Backend::follow_workflows` asks again.
    RunsFailed(RpcError),
    /// The open run, whole, as [`Self::Runs`]. A run left since can still be
    /// on its way, so check which it is.
    Run(Box<WorkflowRunDetail>),
    /// As [`Self::RunsFailed`], for the open run.
    /// `Backend::open_workflow_run` asks again.
    RunFailed(WorkflowRunId, RpcError),
    /// The definitions, whole, as [`Self::Runs`]. One without any
    /// (`ServerConfig::supports_workflow_definitions`) is not asked.
    Definitions(Box<WorkflowDefinitionsSnapshot>),
    /// As [`Self::RunsFailed`], for the definitions.
    /// `Backend::follow_workflow_definitions` asks again.
    DefinitionsFailed(RpcError),
    /// The schedules that start workflows, whole, as [`Self::Runs`]. They came
    /// before the definitions, so a server that has those has these.
    Triggers(Box<WorkflowTriggersSnapshot>),
    /// As [`Self::RunsFailed`], for the schedules.
    /// `Backend::follow_workflow_triggers` asks again.
    TriggersFailed(RpcError),
}
