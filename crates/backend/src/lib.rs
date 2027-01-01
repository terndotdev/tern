//! Runs the server connection off the UI thread.
//!
//! `tern-core` needs a Tokio runtime and GPUI has its own executor, so the
//! connection lives on a thread of its own. It reports to the UI through a
//! [`Sink`] and takes requests from it over a channel.
//!
//! A feature sends its own calls and follows its own streams through
//! [`Backend::call`], [`Backend::subscribe`], [`Backend::with`],
//! [`Backend::with_connection`] and [`Backend::on_connect`], and sends its
//! events to a [`Sink`] of its own.
//!
//! The backend dials the server where its [`Route`] leads, at its own
//! address or at the server tern runs on this Mac, and moves the connection
//! when the route changes.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::stream::{BoxStream, SelectAll, StreamExt as _};
use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tern_core::activity::{self, Presence};
use tern_core::command::{Attempt, NotSent, Refused};
use tern_core::outgoing::{Outgoing, context_records};
use tern_core::transport::{self, ReachError};
use tern_core::{ConnectError, Connection, Endpoint, RpcError, Subscription, Unique};
use tern_protocol::activity::REPORT_CLIENT_ACTIVITY;
use tern_protocol::attachments::{
    AssetUrl, Attachment, CREATE_ASSET_URL, CREATE_UPLOAD_URL, CreateAssetUrlInput,
    CreateUploadUrlInput, ImageUpload, UploadUrl, file_attachment, image_attachment,
};
use tern_protocol::command::{
    Command, ContextRecord, DISPATCH_COMMAND, DispatchResult, LAUNCH_THREAD, LaunchResult,
    LaunchThread, MessageContext, started_subagent_message, started_subagent_thread,
};
use tern_protocol::diff::{GET_TURN_DIFF, GetTurnDiffInput, TurnDiff};
use tern_protocol::git::{ActionProgressEvent, GIT_RUN_STACKED_ACTION, RunStackedActionInput};
use tern_protocol::ids::{CommandId, MessageId, ThreadId, TurnItemId, WorkflowRunId};
use tern_protocol::mcp::{
    MCP_SIGN_IN_COMPLETE, MCP_SIGN_IN_START, McpSignInCompleteInput, McpSignInCompleteResult,
    McpSignInStartInput, McpSignInStartResult,
};
use tern_protocol::project::{
    EntryKind, READ_FILE, ReadFileError, ReadFileInput, ReadFileResult, SEARCH_ENTRIES,
    SearchEntriesInput, SearchEntriesResult,
};
use tern_protocol::project::{PROJECTS_MUTATE, ProjectMutation};
use tern_protocol::project::{SEARCH_CONTENTS, SearchContentsInput, SearchContentsResult};
use tern_protocol::provider_setup::{
    AUTH_CANCEL, AUTH_LOGOUT, AUTH_REMOVE_METHOD, AUTH_RESPOND, AUTH_START, AUTH_SUBSCRIBE,
    AuthRemoveMethodInput, AuthRespondInput, AuthStartInput, AuthState, FlowInput, INSTALL_CANCEL,
    INSTALL_REMOVE, INSTALL_START, INSTALL_SUBSCRIBE, InstallCancelInput, InstallState, SetupInput,
};
use tern_protocol::pull_request::{
    GIT_PREPARE_PULL_REQUEST_THREAD, GIT_RESOLVE_PULL_REQUEST, PULL_REQUESTS_CHECKS,
    PreparePullRequestThreadInput, PreparePullRequestThreadResult, PullRequestChecks,
    PullRequestRef, PullRequestRefInput, ResolvePullRequestResult, ResolvedPullRequest,
};
use tern_protocol::scheduled_task::{SUBSCRIBE_SCHEDULED_TASKS, ScheduledTaskList};
use tern_protocol::search::{
    SEARCH_THREADS, SearchThreadsInput, SearchThreadsResult, ThreadSearchMatch,
};
use tern_protocol::server::{
    ConfigStreamEvent, SUBSCRIBE_SERVER_CONFIG, ServerConfig, ServerProvider, ServerSettings,
    SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::{SUBSCRIBE_SHELL, ShellStreamItem, SubscribeShellInput};
use tern_protocol::thread::{
    CommandOutputFrame, GET_TURN_ITEM, GetTurnItemInput, GetTurnItemResult,
    ORCHESTRATION_PROTOCOL_HEADER, PromptSuggestion, SUBSCRIBE_COMMAND_OUTPUT,
    SUBSCRIBE_PROMPT_SUGGESTION, SUBSCRIBE_THREAD, SubscribeCommandOutputInput,
    SubscribePromptSuggestionInput, SubscribeThreadInput, THREAD_HISTORY_PATH, ThreadHistoryPage,
    ThreadStreamItem, TurnItem,
};
use tern_protocol::usage_limits::{
    CHECK_CLAUDE_ACCOUNT, CONSUME_RESET_CREDIT, CheckClaudeAccountInput, CheckedClaudeAccount,
    ConsumeResetCreditInput, ConsumeResetCreditResult, REFRESH_PROVIDERS, RefreshProvidersInput,
};
use tern_protocol::vcs::{
    CreateRefInput, CreateRefResult, LIST_REFS_MAX_LIMIT, ListRefsInput, ListRefsResult,
    StatusInput, SwitchRefInput, SwitchRefResult, VCS_CREATE_REF, VCS_LIST_REFS,
    VCS_REFRESH_STATUS, VCS_SWITCH_REF, VcsStatus,
};
use tokio::sync::{mpsc, oneshot, watch};

mod coordination;
mod live;
mod route;
mod sink;
mod workflows;
pub use coordination::CoordinationEvent;
#[cfg(feature = "testing")]
pub use live::RecordedLive;
pub use live::Session;
pub use route::Route;
pub use sink::{Gone, Sink};
pub use workflows::WorkflowEvent;

const RETRY_DELAY: Duration = Duration::from_secs(2);
/// A server that leaves a quota read unanswered must not stop later refreshes.
const LIMITS_TIMEOUT: Duration = Duration::from_mins(2);
/// How long a page of older history may take, as upstream allows.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(6);
/// The most a page of older history may hold. The server stops a page at
/// 1 MiB of rows, which decode larger without the compact encodings.
const HISTORY_LIMIT: u64 = 32 * 1024 * 1024;
/// The most bytes of a stored attachment fetched to show it: a little over
/// the largest page an agent shows, which is larger than any image a message
/// takes.
const ATTACHMENT_LIMIT: u64 = 26 * 1024 * 1024;

/// The largest media file read from the server for the image viewer, so a
/// huge one cannot fill memory.
const MEDIA_LIMIT: u64 = 64 * 1024 * 1024;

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

/// What a backend made with [`Backend::record_requests`] was asked.
#[cfg(feature = "testing")]
#[derive(Debug)]
pub enum Recorded {
    Dispatch(Command),
    /// Boxed: a settings patch is much larger than the other requests.
    Settings(Box<UpdateSettingsInput>),
    RecheckSignIn(String),
    /// To read every provider's limits again.
    RefreshLimits,
    /// A Claude account to check, with where its answer goes.
    CheckClaudeAccount(
        CheckClaudeAccountInput,
        oneshot::Sender<Result<CheckedClaudeAccount, String>>,
    ),
}

/// What a backend made with [`Backend::record_git`] was asked.
#[cfg(feature = "testing")]
pub enum RecordedGit {
    Status {
        request: u64,
        cwd: String,
        local_only: bool,
    },
    Action(RunStackedActionInput),
    SwitchRef {
        cwd: String,
        ref_name: String,
    },
    CreateRef {
        cwd: String,
        ref_name: String,
    },
    /// A folder whose branches are listed, with where the answer goes.
    FindRefs(String, oneshot::Sender<Result<ListRefsResult, String>>),
    /// Made with [`Backend::call`], such as the look at the branch before an
    /// action.
    Call(RecordedCall),
}

/// What the user said, as a recording backend was asked to send it
/// ([`Backend::record_said`]). Files are named by their names.
#[cfg(feature = "testing")]
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedSaid {
    /// A command, after those that go `before` it.
    Dispatch {
        command: Command,
        before: Vec<Command>,
        files: Vec<String>,
    },
    /// The first message of a new thread.
    Launch {
        launch: Box<LaunchThread>,
        files: Vec<String>,
    },
    /// Answers to questions, with the files of each by question id.
    Answer {
        command: Command,
        files: Vec<(String, Vec<String>)>,
    },
}

/// What a backend made with [`Backend::record_conversations`] was asked.
#[cfg(feature = "testing")]
#[derive(Debug, PartialEq, Eq)]
pub enum RecordedConversation {
    /// To follow this thread in the main conversation, or none.
    Open(Option<ThreadId>),
    /// To follow this one in the conversation beside it, or none.
    OpenSide(Option<ThreadId>),
    /// To send the bytes of the attachment with this id.
    LoadAttachment(String),
}

/// What a backend made with [`Backend::record_files`] was asked.
#[cfg(feature = "testing")]
#[derive(Debug, PartialEq, Eq)]
pub enum RecordedFiles {
    /// To read this file.
    Read(String),
    /// To search the files for this text, and the number that its answer has.
    Search(Unique, String),
    /// To stop the search that is out.
    CancelSearch,
}

/// A call to a backend made with [`Backend::record_calls`], which its test
/// answers as the server would.
#[cfg(feature = "testing")]
pub struct RecordedCall {
    pub method: &'static str,
    /// The input, as it goes to the server.
    pub input: serde_json::Value,
    answer: Box<dyn FnOnce(Result<serde_json::Value, RpcError>) + Send>,
}

#[cfg(feature = "testing")]
impl RecordedCall {
    /// Answers with `result`, as the server encodes it.
    pub fn answer(self, result: Result<serde_json::Value, RpcError>) {
        (self.answer)(result);
    }
}

enum Request {
    /// Follow this thread instead of the one followed so far, if any.
    Open(Option<ThreadId>),
    /// Follow this side chat beside the open thread, instead of the one
    /// followed so far, if any.
    OpenSide(Option<ThreadId>),
    /// A command, a message's attachments to store first, and the commands
    /// to send before it, each once the one before it went through.
    Dispatch(Command, Vec<Outgoing>, Vec<Command>),
    Launch(Box<LaunchThread>, Vec<Outgoing>),
    /// Answers to questions, with the files attached to each by question id.
    Answer(Command, Vec<(String, Vec<Outgoing>)>),
    LoadAttachment(String),
    /// A media file by its path, as a thread names it: its bytes, or only
    /// its URL when `bytes` is false.
    LoadMedia {
        thread: ThreadId,
        path: String,
        bytes: bool,
    },
    MutateProject(ProjectMutation),
    GetTurnItem(ThreadId, TurnItemId),
    SearchThreads(String),
    /// A feature's call, sent on the connection.
    Call(Call),
    /// The same for one that is taken and answered after [`Backend::finish`] too.
    CallToEnd(Call),
    CallOn(Arc<()>, Call),
    /// A feature's stream, followed on this connection and each one after.
    Subscribe(Follow),
    /// A feature's work on its state.
    With(Work),
    /// A feature's work on its state at the start of this connection and
    /// each one after.
    OnConnect(Connect),
    UpdateSettings(UpdateSettingsInput),
    RefreshLimits,
    RefreshProviders(Option<String>),
    RefreshProvider(RefreshProvidersInput, oneshot::Sender<Result<(), String>>),
    RecheckSignIn(String),
    CheckClaudeAccount(
        CheckClaudeAccountInput,
        oneshot::Sender<Result<CheckedClaudeAccount, String>>,
    ),
    ConsumeResetCredit(ConsumeResetCreditInput),
    ReadFile {
        cwd: String,
        path: String,
        line: Option<u32>,
    },
    FollowOutput(ThreadId, TurnItemId),
    SearchEntries {
        cwd: String,
        query: String,
    },
    SearchContents(Unique, SearchContentsInput),
    CancelContentSearch,
    SwitchRef {
        cwd: String,
        ref_name: String,
    },
    CreateRef {
        cwd: String,
        ref_name: String,
    },
    LoadOlder(ThreadId, String),
    TurnDiff(ThreadId, (u64, u64)),
    ResolvePullRequestRef(
        PullRequestRefInput,
        oneshot::Sender<Result<ResolvedPullRequest, String>>,
    ),
    PreparePullRequestThread(
        PreparePullRequestThreadInput,
        oneshot::Sender<Result<PreparePullRequestThreadResult, String>>,
    ),
    GitStatus {
        request: u64,
        cwd: String,
        local_only: bool,
    },
    RunGitAction(RunStackedActionInput),
    McpSignInStart(
        McpSignInStartInput,
        oneshot::Sender<Result<McpSignInStartResult, String>>,
    ),
    McpSignInComplete(
        McpSignInCompleteInput,
        oneshot::Sender<Result<McpSignInCompleteResult, String>>,
    ),
    /// Follow these provider instances' sign-in and install instead of the
    /// ones followed so far.
    WatchProviderSetup(Vec<String>),
    ProviderSetup(SetupCall, oneshot::Sender<Result<(), String>>),
    FindRefs(String, oneshot::Sender<Result<ListRefsResult, String>>),
    /// Follow this workflow run instead of the one followed so far, if any.
    OpenWorkflowRun(Option<WorkflowRunId>),
    /// Ask for the workflow runs again.
    FollowWorkflows,
    /// Ask for the workflow definitions again.
    FollowWorkflowDefinitions,
    /// Ask for the schedules that start workflows again.
    FollowWorkflowTriggers,
    /// Ask for the threads agents started again.
    FollowCoordination,
}

/// A feature's call: sends itself on the connection and answers on its own.
type Call = Box<dyn FnOnce(&Connection) + Send>;

/// A feature's work on the backend's thread, with the state each feature
/// keeps there and the connection that is up.
type Work = Box<dyn FnOnce(&mut Features, &Connection, &Endpoint) + Send>;

/// A feature's work at the start of each connection, with the state it
/// keeps on the backend's thread.
type Connect = Arc<dyn Fn(&mut Features, &Connection) + Send + Sync>;

/// Opens a feature's stream on a connection, or `None` when the server
/// refuses it. Each item it reads becomes work on the feature's state.
type Follow = Arc<dyn Fn(&Connection) -> Option<BoxStream<'static, Work>> + Send + Sync>;

/// The state each feature keeps on the backend's thread, by its type. It
/// lasts across connections, until the backend stops.
#[derive(Default)]
struct Features(HashMap<TypeId, Box<dyn Any + Send>>);

impl Features {
    fn get<S: Default + Send + 'static>(&mut self) -> &mut S {
        #[expect(
            clippy::expect_used,
            reason = "this is the only insertion into Features and stores S under its own TypeId"
        )]
        let state = self
            .0
            .entry(TypeId::of::<S>())
            .or_insert_with(|| Box::new(S::default()))
            .downcast_mut()
            .expect("each state is kept by its own type");
        state
    }
}

/// A step of setting a provider up through the server. The state after it
/// arrives as [`Event::ProviderAuth`] or [`Event::ProviderInstall`].
#[derive(Debug)]
pub enum SetupCall {
    SignIn(AuthStartInput),
    Respond(AuthRespondInput),
    CancelSignIn(FlowInput),
    RemoveAccount(AuthRemoveMethodInput),
    SignOut(SetupInput),
    Install(SetupInput),
    CancelInstall(InstallCancelInput),
    RemoveInstall(SetupInput),
}

impl SetupCall {
    /// The provider instance the step is for.
    pub fn instance(&self) -> &str {
        match self {
            SetupCall::SignIn(input) => &input.instance_id,
            SetupCall::Respond(input) => &input.instance_id,
            SetupCall::CancelSignIn(input) => &input.instance_id,
            SetupCall::RemoveAccount(input) => &input.instance_id,
            SetupCall::SignOut(input)
            | SetupCall::Install(input)
            | SetupCall::RemoveInstall(input) => &input.instance_id,
            SetupCall::CancelInstall(input) => &input.instance_id,
        }
    }
}

/// How far the window has let go of a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Followed,
    /// Only what goes on to its end ([`Backend::call_to_end`]) is still under way.
    Finishing,
    Over,
}

/// Keeps the connection of a backend up for its last calls, after the window let go of
/// all else of it: [`Backend::finish`]. The backend's thread stops as this drops.
#[derive(Debug)]
#[must_use = "the connection ends as this drops"]
pub struct Finishing(Backend);

impl Finishing {
    /// To make the calls that follow on the last ones.
    pub fn backend(&self) -> &Backend {
        &self.0
    }
}

impl Drop for Finishing {
    fn drop(&mut self) {
        self.0.stage.send_replace(Stage::Over);
    }
}

/// The UI's handle to the backend thread. The thread stops once nobody takes
/// its events, unless something still [keeps](Finishing) the connection.
#[derive(Debug, Clone)]
pub struct Backend {
    requests: mpsc::UnboundedSender<Request>,
    sessions: watch::Receiver<Option<live::Advertised>>,
    stage: watch::Sender<Stage>,
    /// Takes the calls in place of a connection.
    #[cfg(feature = "testing")]
    calls: Option<mpsc::UnboundedSender<RecordedCall>>,
}

impl Backend {
    /// Whether both handles use the same backend thread.
    pub fn same_backend(&self, other: &Self) -> bool {
        self.requests.same_channel(&other.requests)
    }

    /// Follows the server's shell until the UI goes away, reconnecting whenever
    /// the connection drops. Each connection goes where `route` leads, and
    /// moves when it changes. The server is kept told how `presence` is, so
    /// it goes on checking the providers while the window is in use. What it
    /// hears goes to `events`.
    pub fn start(
        endpoint: Endpoint,
        route: impl FnOnce() -> watch::Receiver<Route>,
        presence: watch::Receiver<Presence>,
        events: Sink<Event>,
    ) -> std::io::Result<Self> {
        Self::start_with(
            endpoint,
            route,
            presence,
            events,
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build(),
            |job| {
                std::thread::Builder::new()
                    .name("tern-backend".into())
                    .spawn(job)
            },
        )
    }

    fn start_with(
        endpoint: Endpoint,
        route: impl FnOnce() -> watch::Receiver<Route>,
        mut presence: watch::Receiver<Presence>,
        events: Sink<Event>,
        runtime: std::io::Result<tokio::runtime::Runtime>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) -> std::io::Result<Self> {
        let runtime = runtime?;
        let (requests, mut pending) = mpsc::unbounded_channel();
        let (live, sessions) = watch::channel(None);
        let (stage, mut stages) = watch::channel(Stage::Followed);
        // Resolving a route can start a local server. Wait until both the
        // runtime and its worker exist before asking the UI to do that.
        let (ready, waiting) = oneshot::channel();
        spawn(Box::new(move || {
            runtime.block_on(async {
                let Ok(mut route) = waiting.await else { return };
                let mut over = stages.clone();
                let over = async {
                    events.closed().await;
                    // It fails once no handle is left, and then nothing waits for the rest.
                    let _ = over.wait_for(|stage| *stage != Stage::Finishing).await;
                };
                tokio::select! {
                    () = over => {}
                    () = run(
                        &endpoint,
                        &mut route,
                        &events,
                        &mut pending,
                        &mut presence,
                        live,
                        &mut stages,
                    ) => {}
                }
            });
        }))?;
        ready
            .send(route())
            .map_err(|_| std::io::Error::other("backend stopped during startup"))?;
        Ok(Self {
            requests,
            sessions,
            stage,
            #[cfg(feature = "testing")]
            calls: None,
        })
    }

    /// A backend with no server behind it: what is sent to it goes nowhere,
    /// and nothing comes back.
    #[cfg(feature = "testing")]
    pub fn unconnected() -> Self {
        let (requests, _) = mpsc::unbounded_channel();
        Self {
            requests,
            sessions: watch::channel(None).1,
            stage: watch::Sender::new(Stage::Followed),
            calls: None,
        }
    }

    /// A backend that records dispatched commands, settings it is asked to
    /// save, sign-ins it is asked to check again, limits it is asked to read
    /// again and Claude accounts it is asked to check, without opening a
    /// connection.
    #[cfg(feature = "testing")]
    pub fn record_requests() -> (Self, impl FnMut() -> Vec<Recorded>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            sessions: watch::channel(None).1,
            stage: watch::Sender::new(Stage::Followed),
            calls: None,
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|request| match request {
                    Request::Dispatch(command, _, _) => Some(Recorded::Dispatch(command)),
                    Request::UpdateSettings(input) => Some(Recorded::Settings(Box::new(input))),
                    Request::RecheckSignIn(instance) => Some(Recorded::RecheckSignIn(instance)),
                    Request::RefreshLimits => Some(Recorded::RefreshLimits),
                    Request::CheckClaudeAccount(input, reply) => {
                        Some(Recorded::CheckClaudeAccount(input, reply))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// A backend that records dispatched commands without opening a connection.
    #[cfg(feature = "testing")]
    pub fn record_dispatches() -> (Self, impl FnMut() -> Vec<Command>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            sessions: watch::channel(None).1,
            stage: watch::Sender::new(Stage::Followed),
            calls: None,
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|request| match request {
                    Request::Dispatch(command, _, _) => Some(command),
                    _ => None,
                })
                .collect()
        })
    }

    /// A backend that records what it is asked about Git, without opening a
    /// connection. Each time, the calls come after the rest.
    #[cfg(feature = "testing")]
    pub fn record_git() -> (Self, impl FnMut() -> Vec<RecordedGit>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let (calls, mut called) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            sessions: watch::channel(None).1,
            stage: watch::Sender::new(Stage::Followed),
            calls: Some(calls),
        };
        (backend, move || {
            let requests = std::iter::from_fn(|| received.try_recv().ok());
            let git = requests.filter_map(|request| match request {
                Request::GitStatus {
                    request,
                    cwd,
                    local_only,
                } => Some(RecordedGit::Status {
                    request,
                    cwd,
                    local_only,
                }),
                Request::RunGitAction(input) => Some(RecordedGit::Action(input)),
                Request::SwitchRef { cwd, ref_name } => {
                    Some(RecordedGit::SwitchRef { cwd, ref_name })
                }
                Request::CreateRef { cwd, ref_name } => {
                    Some(RecordedGit::CreateRef { cwd, ref_name })
                }
                Request::FindRefs(cwd, reply) => Some(RecordedGit::FindRefs(cwd, reply)),
                _ => None,
            });
            let calls = std::iter::from_fn(|| called.try_recv().ok());
            git.chain(calls.map(RecordedGit::Call)).collect()
        })
    }

    /// A backend that records what the conversations ask of it, without opening a
    /// connection.
    #[cfg(feature = "testing")]
    pub fn record_conversations() -> (Self, impl FnMut() -> Vec<RecordedConversation>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            ..Self::unconnected()
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|request| match request {
                    Request::Open(thread) => Some(RecordedConversation::Open(thread)),
                    Request::OpenSide(thread) => Some(RecordedConversation::OpenSide(thread)),
                    Request::LoadAttachment(id) => Some(RecordedConversation::LoadAttachment(id)),
                    _ => None,
                })
                .collect()
        })
    }

    /// A backend that records what the user says, and in which order that goes, without
    /// opening a connection.
    #[cfg(feature = "testing")]
    pub fn record_said() -> (Self, impl FnMut() -> Vec<RecordedSaid>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            ..Self::unconnected()
        };
        let names = |files: Vec<Outgoing>| {
            let files = files.into_iter();
            files
                .map(|file| file.attachment.name().to_owned())
                .collect()
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|request| match request {
                    Request::Dispatch(command, files, before) => Some(RecordedSaid::Dispatch {
                        command,
                        before,
                        files: names(files),
                    }),
                    Request::Launch(launch, files) => Some(RecordedSaid::Launch {
                        launch,
                        files: names(files),
                    }),
                    Request::Answer(command, files) => {
                        let files = files.into_iter();
                        let files = files.map(|(question, files)| (question, names(files)));
                        Some(RecordedSaid::Answer {
                            command,
                            files: files.collect(),
                        })
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// A backend that records which files it is asked to read and what to search them for,
    /// without opening a connection.
    #[cfg(feature = "testing")]
    pub fn record_files() -> (Self, impl FnMut() -> Vec<RecordedFiles>) {
        let (requests, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            requests,
            ..Self::unconnected()
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|request| match request {
                    Request::ReadFile { path, .. } => Some(RecordedFiles::Read(path)),
                    Request::SearchContents(number, input) => {
                        Some(RecordedFiles::Search(number, input.query))
                    }
                    Request::CancelContentSearch => Some(RecordedFiles::CancelSearch),
                    _ => None,
                })
                .collect()
        })
    }

    /// A backend whose calls ([`Self::call`]) wait for the test to answer
    /// them, without opening a connection.
    #[cfg(feature = "testing")]
    pub fn record_calls() -> (Self, impl FnMut() -> Vec<RecordedCall>) {
        let (calls, mut received) = mpsc::unbounded_channel();
        let backend = Self {
            calls: Some(calls),
            ..Self::unconnected()
        };
        (backend, move || {
            std::iter::from_fn(|| received.try_recv().ok()).collect()
        })
    }

    /// Follows `thread` as well as the shell, or no thread for `None`. Its
    /// stream starts with a snapshot.
    pub fn open_thread(&self, thread: Option<ThreadId>) {
        // A send fails only once the backend thread is gone, and it outlives the UI.
        let _ = self.requests.send(Request::Open(thread));
    }

    /// Follows `thread`, a side chat, beside the open thread, or none for
    /// `None`. Its items arrive as [`Event::Thread`] too, and its stream
    /// starts with a snapshot.
    pub fn open_side_thread(&self, thread: Option<ThreadId>) {
        // A send fails only once the backend thread is gone, and it outlives the UI.
        let _ = self.requests.send(Request::OpenSide(thread));
    }

    /// Sends `command` to the server, whose answer arrives as
    /// [`Event::CommandTaken`] or [`Event::CommandFailed`]. One that the
    /// connection was lost before counts as failed. While the connection is
    /// down the command waits for the next one.
    pub fn dispatch(&self, command: Command) {
        self.dispatch_with(command, Vec::new());
    }

    /// Sends `command`, a message, with `attachments` stored first and
    /// attached, and the records of their chips.
    pub fn dispatch_with(&self, command: Command, attachments: Vec<Outgoing>) {
        self.dispatch_after(Vec::new(), command, attachments);
    }

    /// Sends `command` as [`Self::dispatch_with`] does, once `before` went
    /// through one by one, after its attachments are stored. When one of
    /// them fails, `command` is not sent.
    pub fn dispatch_after(
        &self,
        before: Vec<Command>,
        command: Command,
        attachments: Vec<Outgoing>,
    ) {
        let _ = self
            .requests
            .send(Request::Dispatch(command, attachments, before));
    }

    /// Answers questions with `command`, once the files attached to each
    /// answer, by question id, are stored and attached to it.
    pub fn answer(&self, command: Command, attachments: Vec<(String, Vec<Outgoing>)>) {
        let _ = self.requests.send(Request::Answer(command, attachments));
    }

    /// Fetches a stored attachment's bytes, to show an image a message
    /// carries. They arrive as [`Event::AttachmentBytes`].
    pub fn load_attachment(&self, id: String) {
        let _ = self.requests.send(Request::LoadAttachment(id));
    }

    /// Fetches the bytes of a media file anywhere on the server's machine,
    /// such as an image outside the thread's folder, by its absolute path.
    /// They arrive as [`Event::MediaBytes`].
    pub fn load_media(&self, thread: ThreadId, path: String) {
        let _ = self.requests.send(Request::LoadMedia {
            thread,
            path,
            bytes: true,
        });
    }

    /// Asks the server for a URL the browser opens a media file at, such as
    /// a video or a PDF, by its absolute path. It arrives as
    /// [`Event::MediaUrl`].
    pub fn media_url(&self, thread: ThreadId, path: String) {
        let _ = self.requests.send(Request::LoadMedia {
            thread,
            path,
            bytes: false,
        });
    }

    /// Streams a running command's output, as [`Event::CommandOutput`], until
    /// the command ends.
    pub fn follow_output(&self, thread: ThreadId, item: TurnItemId) {
        let _ = self.requests.send(Request::FollowOutput(thread, item));
    }

    /// Changes the server's settings. The result arrives as
    /// [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn update_settings(&self, patch: SettingsPatch) {
        let input = UpdateSettingsInput::patch(patch);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Saves one provider instance's settings, whole. The settings arrive
    /// as [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn save_provider_instance(&self, instance: &str, settings: serde_json::Value) {
        let input = UpdateSettingsInput::upsert_instance(instance, settings);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Forgets one provider instance's settings. The settings arrive as
    /// [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn remove_provider_instance(&self, instance: &str) {
        let input = UpdateSettingsInput::remove_instance(instance);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Follows these provider instances' sign-in and install, as
    /// [`Event::ProviderAuth`] and [`Event::ProviderInstall`], across
    /// reconnects.
    pub fn watch_provider_setup(&self, instances: Vec<String>) {
        let _ = self.requests.send(Request::WatchProviderSetup(instances));
    }

    /// Takes a step of setting a provider up. The answer says whether the
    /// server took it, or why not in its words.
    pub fn provider_setup(&self, call: SetupCall) -> oneshot::Receiver<Result<(), String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::ProviderSetup(call, reply));
        answer
    }

    /// Asks the server to read every provider's usage limits again. The end
    /// arrives as [`Event::LimitsRefreshed`].
    pub fn refresh_limits(&self) {
        let _ = self.requests.send(Request::RefreshLimits);
    }

    /// Asks the server to check one provider again, or all of them, such as
    /// whether it is signed in. The end arrives as
    /// [`Event::ProvidersRefreshed`].
    pub fn refresh_providers(&self, instance: Option<String>) {
        let _ = self.requests.send(Request::RefreshProviders(instance));
    }

    /// Asks the server to check one provider again with `input`, as a
    /// provider card's refresh asks. Its own answer comes back on the
    /// receiver, not as [`Event::ProvidersRefreshed`], so the card knows its
    /// check, and no other, has ended.
    pub fn refresh_provider(
        &self,
        input: RefreshProvidersInput,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::RefreshProvider(input, reply));
        answer
    }

    /// Asks the server to check `instance` again past what it cached, as its
    /// sign-in changed outside the server. The end arrives as
    /// [`Event::ProvidersRefreshed`].
    pub fn recheck_sign_in(&self, instance: String) {
        let _ = self.requests.send(Request::RecheckSignIn(instance));
    }

    /// Asks the server to read the limits of a Claude account not in use,
    /// with Claude Code in its folder.
    pub fn check_claude_account(
        &self,
        input: CheckClaudeAccountInput,
    ) -> oneshot::Receiver<Result<CheckedClaudeAccount, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self
            .requests
            .send(Request::CheckClaudeAccount(input, reply));
        answer
    }

    /// Redeems a banked reset of a provider's limits. What it did arrives as
    /// [`Event::ResetCreditUsed`].
    pub fn consume_reset_credit(&self, instance_id: String, credit_id: Option<String>) {
        let input = ConsumeResetCreditInput {
            instance_id,
            credit_id,
        };
        let _ = self.requests.send(Request::ConsumeResetCredit(input));
    }

    /// Reads a file from the server. It arrives as [`Event::FileRead`].
    pub fn read_file(&self, cwd: String, path: String, line: Option<u32>) {
        let _ = self.requests.send(Request::ReadFile { cwd, path, line });
    }

    /// Calls `method` with `input` on the connection, once one is up. The
    /// answer says what the server returned.
    pub fn call<I, O>(
        &self,
        method: &'static str,
        input: I,
    ) -> oneshot::Receiver<Result<O, RpcError>>
    where
        I: Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        self.request(method, input, false)
    }

    /// The same for a call that goes on to its answer though the window lets go of the
    /// server meanwhile ([`Self::finish`]), and that can be made then too. It is sent at
    /// once, not as the answer is first waited for.
    pub fn call_to_end<I, O>(
        &self,
        method: &'static str,
        input: I,
    ) -> impl Future<Output = Result<O, RpcError>> + Send + use<I, O>
    where
        I: Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        let answer = self.request(method, input, true);
        let mut stages = self.stage.subscribe();
        async move {
            let over = async {
                if stages
                    .wait_for(|stage| *stage == Stage::Over)
                    .await
                    .is_err()
                {
                    // No handle is left, but the call may still be answered.
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                biased;
                answer = answer => answer.unwrap_or(Err(RpcError::Interrupted)),
                () = over => Err(RpcError::Interrupted),
            }
        }
    }

    /// Has only what [`Self::call_to_end`] asked for go on, for as long as the result is
    /// kept. All else ends as if the connection closed, and nothing else is taken any more.
    /// Call it before the events are let go of, which would stop the backend.
    pub fn finish(&self) -> Finishing {
        self.stage.send_replace(Stage::Finishing);
        Finishing(self.clone())
    }

    fn request<I, O>(
        &self,
        method: &'static str,
        input: I,
        to_end: bool,
    ) -> oneshot::Receiver<Result<O, RpcError>>
    where
        I: Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        #[cfg(feature = "testing")]
        if let Some(calls) = &self.calls {
            let _ = calls.send(RecordedCall {
                method,
                input: serde_json::to_value(input).unwrap_or_default(),
                answer: Box::new(move |result| {
                    let _ = reply.send(result.and_then(|value| {
                        serde_json::from_value(value)
                            .map_err(|error| RpcError::Decode(error.to_string()))
                    }));
                }),
            });
            return answer;
        }
        let call: Call = Box::new(move |connection| {
            let connection = connection.clone();
            tokio::spawn(async move {
                let result = match to_end {
                    true => connection.call_to_end::<O>(method, input).await,
                    false => connection.call::<O>(method, input).await,
                };
                let _ = reply.send(result);
            });
        });
        let _ = self.requests.send(match to_end {
            true => Request::CallToEnd(call),
            false => Request::Call(call),
        });
        answer
    }

    /// Asks the server for the URL of an asset, once a connection is up: the
    /// whole address, which a web view loads with no sign-in of its own.
    pub fn asset_url(
        &self,
        input: CreateAssetUrlInput,
    ) -> oneshot::Receiver<Result<String, RpcError>> {
        // The test gives the whole address, as this does.
        #[cfg(feature = "testing")]
        if self.calls.is_some() {
            return self.call(CREATE_ASSET_URL, input);
        }
        let (reply, answer) = oneshot::channel();
        let work: Work = Box::new(move |_, connection, endpoint| {
            let (connection, endpoint) = (connection.clone(), endpoint.clone());
            tokio::spawn(async move {
                let _ = reply.send(asset_url(&connection, &endpoint, input).await);
            });
        });
        let _ = self.requests.send(Request::With(work));
        answer
    }

    /// Follows `method`'s stream on this connection and on each one after
    /// it. Each item goes to `item` on the backend's thread, with the
    /// feature's state `S`, and can go on to the UI from there. A stream the
    /// server refuses or ends, or an item tern cannot read, stops it until
    /// the next connection.
    pub fn subscribe<I, T, S>(
        &self,
        method: &'static str,
        input: I,
        item: impl Fn(T, &mut S) + Clone + Send + Sync + 'static,
    ) where
        I: Serialize + Clone + Send + Sync + 'static,
        T: DeserializeOwned + Send + 'static,
        S: Default + Send + 'static,
    {
        let follow: Follow = Arc::new(move |connection| {
            let items = connection.subscribe::<T>(method, input.clone()).ok()?;
            let items = futures_util::stream::unfold(items, |mut items| async move {
                match items.next().await {
                    Some(Ok(value)) => Some((value, items)),
                    Some(Err(_)) | None => None,
                }
            });
            let item = item.clone();
            let work = items.map(move |value| -> Work {
                let item = item.clone();
                Box::new(move |features, _, _| item(value, features.get::<S>()))
            });
            Some(work.boxed())
        });
        let _ = self.requests.send(Request::Subscribe(follow));
    }

    /// Runs `work` on the backend's thread, once a connection is up, with
    /// the feature's state `S`: made with `Default` the first time, and kept
    /// across connections until the backend stops. Work that starts tasks
    /// runs them on the backend's runtime.
    pub fn with<S: Default + Send + 'static>(
        &self,
        work: impl FnOnce(&mut S, &Endpoint) + Send + 'static,
    ) {
        let work: Work = Box::new(move |features, _, endpoint| work(features.get::<S>(), endpoint));
        let _ = self.requests.send(Request::With(work));
    }

    /// Runs `work` on the backend's thread as [`Self::with`] does, with the
    /// connection that is up in place of the endpoint. Tasks it starts on
    /// that connection end with it.
    pub fn with_connection<S: Default + Send + 'static>(
        &self,
        work: impl FnOnce(&mut S, &Connection) + Send + 'static,
    ) {
        let work: Work =
            Box::new(move |features, connection, _| work(features.get::<S>(), connection));
        let _ = self.requests.send(Request::With(work));
    }

    /// Runs `work` with the feature's state `S` on the connection that is
    /// up, and again at the start of each connection after it, before the
    /// requests that waited for that connection.
    pub fn on_connect<S: Default + Send + 'static>(
        &self,
        work: impl Fn(&mut S, &Connection) + Send + Sync + 'static,
    ) {
        let connect: Connect =
            Arc::new(move |features, connection| work(features.get::<S>(), connection));
        let _ = self.requests.send(Request::OnConnect(connect));
    }

    /// Searches the threads' messages for `query`. The matches arrive as
    /// [`Event::SearchResults`].
    pub fn search_threads(&self, query: String) {
        let _ = self.requests.send(Request::SearchThreads(query));
    }

    /// Fetches a turn item whole. It arrives as [`Event::TurnItem`].
    pub fn get_turn_item(&self, thread: ThreadId, item: TurnItemId) {
        let _ = self.requests.send(Request::GetTurnItem(thread, item));
    }

    /// Searches the files under `cwd` for `query`. They arrive as
    /// [`Event::Entries`].
    pub fn search_entries(&self, cwd: String, query: String) {
        let _ = self.requests.send(Request::SearchEntries { cwd, query });
    }

    /// Searches the text of the files under a folder, in place of any text
    /// search still out, which the server stops. The lines arrive as
    /// [`Event::ContentsFound`] with `ticket`.
    pub fn search_contents(&self, ticket: Unique, input: SearchContentsInput) {
        let _ = self.requests.send(Request::SearchContents(ticket, input));
    }

    /// Stops the text search still out, if any.
    pub fn cancel_content_search(&self) {
        let _ = self.requests.send(Request::CancelContentSearch);
    }

    /// Checks `ref_name` out in `cwd`. The outcome arrives as
    /// [`Event::CheckedOut`].
    pub fn switch_ref(&self, cwd: String, ref_name: String) {
        let _ = self.requests.send(Request::SwitchRef { cwd, ref_name });
    }

    /// Creates the branch `ref_name` in `cwd` and checks it out. The outcome
    /// arrives as [`Event::CheckedOut`].
    pub fn create_ref(&self, cwd: String, ref_name: String) {
        let _ = self.requests.send(Request::CreateRef { cwd, ref_name });
    }

    /// Reads the repository state of `cwd` again. It arrives as
    /// [`Event::GitStatus`].
    pub fn git_status(&self, request: u64, cwd: String, local_only: bool) {
        let _ = self.requests.send(Request::GitStatus {
            request,
            cwd,
            local_only,
        });
    }

    /// Runs a Git action. Its steps arrive as [`Event::GitProgress`], and
    /// [`Event::GitActionEnded`] follows the last.
    pub fn run_git_action(&self, input: RunStackedActionInput) {
        let _ = self.requests.send(Request::RunGitAction(input));
    }

    /// Fetches the page of a thread's conversation before `cursor`. It
    /// arrives as [`Event::OlderPage`].
    pub fn load_older(&self, thread: ThreadId, cursor: String) {
        let _ = self.requests.send(Request::LoadOlder(thread, cursor));
    }

    /// Fetches what a thread's runs changed between two turn counts. It
    /// arrives as [`Event::TurnDiff`].
    pub fn turn_diff(&self, thread: ThreadId, range: (u64, u64)) {
        let _ = self.requests.send(Request::TurnDiff(thread, range));
    }

    /// Fetches a pull request's checks for the view that requested them.
    pub fn pull_request_checks(
        &self,
        reference: PullRequestRef,
    ) -> oneshot::Receiver<Result<Option<PullRequestChecks>, RpcError>> {
        self.call(PULL_REQUESTS_CHECKS, reference)
    }

    /// Looks up the pull request a typed reference names.
    pub fn resolve_pull_request(
        &self,
        input: PullRequestRefInput,
    ) -> oneshot::Receiver<Result<ResolvedPullRequest, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self
            .requests
            .send(Request::ResolvePullRequestRef(input, reply));
        answer
    }

    /// Asks the server for the page to sign an agent's MCP server in on.
    pub fn mcp_sign_in_start(
        &self,
        input: McpSignInStartInput,
    ) -> oneshot::Receiver<Result<McpSignInStartResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::McpSignInStart(input, reply));
        answer
    }

    /// Hands the server the address the browser landed on after approving
    /// an MCP server's sign-in.
    pub fn mcp_sign_in_complete(
        &self,
        input: McpSignInCompleteInput,
    ) -> oneshot::Receiver<Result<McpSignInCompleteResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::McpSignInComplete(input, reply));
        answer
    }

    /// Checks a pull request's branch out for a new thread.
    pub fn prepare_pull_request_thread(
        &self,
        input: PreparePullRequestThreadInput,
    ) -> oneshot::Receiver<Result<PreparePullRequestThreadResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self
            .requests
            .send(Request::PreparePullRequestThread(input, reply));
        answer
    }

    /// Changes a project. A failure arrives as [`Event::CommandFailed`].
    pub fn mutate_project(&self, mutation: ProjectMutation) {
        let _ = self.requests.send(Request::MutateProject(mutation));
    }

    /// Lists the branches of the repository `cwd` is in.
    pub fn find_refs(&self, cwd: String) -> oneshot::Receiver<Result<ListRefsResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::FindRefs(cwd, reply));
        answer
    }

    /// Starts a thread. Success arrives as [`Event::Launched`], and a failure
    /// as [`Event::CommandFailed`].
    pub fn launch(&self, launch: LaunchThread, images: Vec<Outgoing>) {
        let _ = self
            .requests
            .send(Request::Launch(Box::new(launch), images));
    }
}

async fn run(
    endpoint: &Endpoint,
    route: &mut watch::Receiver<Route>,
    events: &Sink<Event>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    presence: &mut watch::Receiver<Presence>,
    live: watch::Sender<Option<live::Advertised>>,
    stages: &mut watch::Receiver<Stage>,
) {
    // Kept across connections, so a reconnect picks the threads up again.
    let mut open = None;
    let mut side = None;
    let mut workflow_run = None;
    let mut features = Features::default();
    let mut follows = Vec::new();
    let mut connects = Vec::new();
    let mut setup = Vec::new();
    loop {
        // A send fails only once the receiver is gone, and then `start` stops this loop.
        let _ = events.send(Event::Status(ConnectionStatus::Connecting));
        let dialed = route::dial(route, endpoint).await;
        let reason = match Connection::connect(&dialed).await {
            Ok(connection) => {
                if *stages.borrow() == Stage::Finishing {
                    // The window let go of the server while there was no connection to it.
                    return finish(&connection, requests).await;
                }
                let reporter = connection.clone();
                let id = Arc::new(());
                let session = session(
                    connection,
                    &id,
                    &live,
                    &dialed,
                    events,
                    requests,
                    &mut open,
                    &mut side,
                    &mut workflow_run,
                    &mut features,
                    &mut follows,
                    &mut connects,
                    &mut setup,
                );
                let result = tokio::select! {
                    () = let_go(stages) => {
                        live.send_replace(None);
                        return finish(&reporter, requests).await;
                    }
                    reason = session => Some(reason),
                    never = report_presence(&reporter, presence) => match never {},
                    // The session drops with its streams, and the next one
                    // starts from snapshots where the route leads now.
                    () = route::moved(route, endpoint, &dialed) => None,
                };
                live.send_replace(None);
                match result {
                    Some(reason) => reason,
                    None => continue,
                }
            }
            Err(ConnectError::Refused { status: 401, .. }) => {
                let _ = events.send(Event::Status(ConnectionStatus::Unauthorized));
                return;
            }
            Err(ConnectError::Reach(ReachError::Unencrypted(_))) => {
                let _ = events.send(Event::Status(ConnectionStatus::Unencrypted));
                route::moved(route, endpoint, &dialed).await;
                continue;
            }
            Err(error) => error.to_string(),
        };
        let _ = events.send(Event::Status(ConnectionStatus::Disconnected(reason)));
        // A route that changes meanwhile, as when tern started its server
        // again, is dialed at once.
        tokio::select! {
            () = tokio::time::sleep(RETRY_DELAY) => {}
            () = route::moved(route, endpoint, &dialed) => {}
        }
    }
}

/// Resolves once the window lets go of the server but for its last calls.
async fn let_go(stages: &mut watch::Receiver<Stage>) {
    let finishing = stages.wait_for(|stage| *stage == Stage::Finishing).await;
    if finishing.is_err() {
        // No handle is left to say so.
        std::future::pending().await
    }
}

/// Has only the calls that go on to their end go on over `connection`, once the window let
/// go of all else.
async fn finish(connection: &Connection, requests: &mut mpsc::UnboundedReceiver<Request>) {
    connection.finish();
    while let Some(request) = requests.recv().await {
        if let Request::CallToEnd(call) = request {
            call(connection);
        }
    }
}

/// Keeps the server told how the window is for as long as the connection
/// lasts: at once, then every interval and soon after each change.
async fn report_presence(
    connection: &Connection,
    presence: &mut watch::Receiver<Presence>,
) -> Infallible {
    let mut tick = tokio::time::interval(activity::REPORT_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => report_activity(connection, &presence.borrow_and_update()),
            changed = presence.changed() => match changed {
                Ok(()) => tick.reset_after(activity::REPORT_DEBOUNCE),
                // The window is gone, and the backend goes with it.
                Err(_) => std::future::pending().await,
            },
        }
    }
}

/// Tells the server how the window is. The answer is not waited for: the
/// next report replaces this one.
fn report_activity(connection: &Connection, presence: &Presence) {
    let report = presence.report(Instant::now(), Timestamp::now());
    let connection = connection.clone();
    tokio::spawn(async move {
        let call = connection.call::<serde_json::Value>(REPORT_CLIENT_ACTIVITY, report);
        let _ = tokio::time::timeout(activity::REPORT_TIMEOUT, call).await;
    });
}

/// Follows the shell and the open thread over one connection and returns why
/// it ended.
// What a session keeps across reconnects comes in one argument each.
#[allow(clippy::too_many_arguments)]
async fn session(
    connection: Connection,
    id: &Arc<()>,
    live: &watch::Sender<Option<live::Advertised>>,
    endpoint: &Endpoint,
    events: &Sink<Event>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    open: &mut Option<ThreadId>,
    side: &mut Option<ThreadId>,
    workflow_run: &mut Option<WorkflowRunId>,
    features: &mut Features,
    follows: &mut Vec<Follow>,
    connects: &mut Vec<Connect>,
    setup: &mut Vec<String>,
) -> String {
    // Each session starts from full snapshots, which replace what the UI
    // holds, so nothing has to be resumed after a reconnect.
    let input = SubscribeShellInput {
        request_completion_marker: Some(true),
        ..Default::default()
    };
    let mut shell = match connection.subscribe::<ShellStreamItem>(SUBSCRIBE_SHELL, input) {
        Ok(items) => items,
        Err(error) => return error.to_string(),
    };
    let mut thread = match follow(&connection, open.as_ref()) {
        Ok(thread) => thread,
        Err(error) => return error.to_string(),
    };
    let mut side_thread = match follow(&connection, side.as_ref()) {
        Ok(thread) => thread,
        Err(error) => return error.to_string(),
    };
    let _ = events.send(Event::Status(ConnectionStatus::Connected));
    for connect in connects.iter() {
        connect(features, &connection);
    }
    // The text search out now. Aborting it drops its call, which stops it
    // on the server.
    let mut _content_search: Option<AbortOnDrop> = None;
    // Dropped with the session, which ends its stream.
    let mut _suggestions = follow_suggestions(&connection, events, open.as_ref());
    // Dropped with the session, which ends their streams.
    let mut _setup = follow_provider_setup(&connection, events, setup);
    // The features' streams. Dropped with the session, which ends them.
    let mut followed = SelectAll::new();
    followed.extend(follows.iter().filter_map(|follow| follow(&connection)));
    // The config comes first, then each change to the providers and their
    // usage limits.
    let mut config = connection
        .subscribe::<ConfigStreamEvent>(SUBSCRIBE_SERVER_CONFIG, serde_json::json!({}))
        .ok();
    // A server without scheduled tasks refuses the stream; nothing else
    // depends on it.
    let mut scheduled = connection
        .subscribe::<ScheduledTaskList>(SUBSCRIBE_SCHEDULED_TASKS, serde_json::json!({}))
        .ok();
    if scheduled.is_none() {
        let _ = events.send(Event::ScheduledTasksUnavailable);
    }
    // Followed once the config says the server has workflows.
    let mut workflows = workflows::WorkflowStreams::default();
    let mut coordination = coordination::CoordinationStream::default();

    loop {
        tokio::select! {
            item = shell.next() => match item {
                Some(Ok(item)) => {
                    let _ = events.send(Event::Shell(item));
                }
                // One row tern cannot read should not cost the rest of the list.
                Some(Err(RpcError::Decode(error))) => eprintln!("skipped a shell item: {error}"),
                Some(Err(error)) => return error.to_string(),
                None => return "the server ended the shell stream".to_owned(),
            },
            item = next(&mut thread) => {
                if let Err(reason) = forward_thread_item(open.as_ref(), item, &mut thread, events) {
                    return reason;
                }
            },
            item = next(&mut side_thread) => {
                if let Err(reason) = forward_thread_item(side.as_ref(), item, &mut side_thread, events) {
                    return reason;
                }
            },
            Some(work) = followed.next() => work(features, &connection, endpoint),
            Some(event) = next_config(&mut config) => match event {
                Ok(ConfigStreamEvent::Snapshot { config }) => {
                    live.send_replace(Some(live::Advertised {
                        id: id.clone(),
                        environment: config.environment.clone(),
                    }));
                    workflows.start(&connection, &config, workflow_run.as_ref());
                    coordination.start(&connection, &config);
                    let _ = events.send(Event::Config(*config));
                }
                Ok(ConfigStreamEvent::ProviderStatuses { payload }) => {
                    let _ = events.send(Event::Providers(payload.providers));
                }
                Ok(ConfigStreamEvent::SettingsUpdated { payload }) => {
                    let _ = events.send(Event::Settings(payload.settings));
                }
                Ok(ConfigStreamEvent::Other) => {}
                Err(RpcError::Decode(error)) => eprintln!("skipped a config item: {error}"),
                // The rest of the session does not depend on it.
                Err(error) => {
                    eprintln!("the config stream ended: {error}");
                    config = None;
                }
            },
            Some(list) = next_scheduled(&mut scheduled) => match list {
                Ok(list) => {
                    let _ = events.send(Event::ScheduledTasks(list));
                }
                Err(RpcError::Decode(error)) => eprintln!("skipped a scheduled task list: {error}"),
                Err(error) => {
                    eprintln!("the scheduled task stream ended: {error}");
                    scheduled = None;
                    let _ = events.send(Event::ScheduledTasksUnavailable);
                }
            },
            event = workflows.next() => {
                let _ = events.send(Event::Workflows(event));
            },
            event = coordination.next() => {
                let _ = events.send(Event::Coordination(event));
            },
            Some(request) = requests.recv() => match request {
                Request::Call(call) | Request::CallToEnd(call) => call(&connection),
                Request::CallOn(expected, call) => {
                    if Arc::ptr_eq(id, &expected) {
                        call(&connection);
                    }
                }
                Request::Subscribe(follow) => {
                    followed.extend(follow(&connection));
                    follows.push(follow);
                }
                Request::With(work) => work(features, &connection, endpoint),
                Request::OnConnect(connect) => {
                    connect(features, &connection);
                    connects.push(connect);
                }
                Request::WatchProviderSetup(instances) => {
                    if *setup != instances {
                        // Dropping the old streams interrupts them on the server.
                        _setup = follow_provider_setup(&connection, events, &instances);
                        *setup = instances;
                    }
                }
                Request::ProviderSetup(call, reply) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = provider_setup(&connection, &events, call).await;
                        let _ = reply.send(result);
                    });
                }
                Request::Open(id) => {
                    // Dropping the old subscription interrupts its stream on the server.
                    thread = match follow(&connection, id.as_ref()) {
                        Ok(thread) => thread,
                        Err(error) => return error.to_string(),
                    };
                    _suggestions = follow_suggestions(&connection, events, id.as_ref());
                    *open = id;
                }
                Request::OpenSide(id) => {
                    // Dropping the old subscription interrupts its stream on the server.
                    side_thread = match follow(&connection, id.as_ref()) {
                        Ok(thread) => thread,
                        Err(error) => return error.to_string(),
                    };
                    *side = id;
                }
                Request::OpenWorkflowRun(run) => {
                    workflows.open(&connection, run.as_ref());
                    *workflow_run = run;
                }
                Request::FollowWorkflows => workflows.follow(&connection),
                Request::FollowWorkflowDefinitions => workflows.follow_definitions(&connection),
                Request::FollowWorkflowTriggers => workflows.follow_triggers(&connection),
                Request::FollowCoordination => coordination.follow(&connection),
                Request::FollowOutput(thread, item) => {
                    let input = SubscribeCommandOutputInput {
                        thread_id: thread.clone(),
                        item_id: item.clone(),
                    };
                    let mut frames = match connection
                        .subscribe::<CommandOutputFrame>(SUBSCRIBE_COMMAND_OUTPUT, input)
                    {
                        Ok(frames) => frames,
                        Err(error) => return error.to_string(),
                    };
                    let events = events.clone();
                    tokio::spawn(async move {
                        // The stream ends with the command, or with the connection.
                        while let Some(Ok(frame)) = frames.next().await {
                            let event = Event::CommandOutput(thread.clone(), item.clone(), frame);
                            if events.send(event).is_err() {
                                break;
                            }
                        }
                    });
                }
                Request::LoadAttachment(id) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let result = attachment_bytes(&connection, &endpoint, &id).await;
                        let _ = events.send(Event::AttachmentBytes(id, result));
                    });
                }
                Request::LoadMedia {
                    thread,
                    path,
                    bytes,
                } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let input = CreateAssetUrlInput::media_file(thread.as_str(), &path);
                        let url = asset_url(&connection, &endpoint, input)
                            .await
                            .map_err(|error| error.to_string());
                        let event = if bytes {
                            let result = match url {
                                Ok(url) => asset_bytes(url, &endpoint, MEDIA_LIMIT).await,
                                Err(error) => Err(error),
                            };
                            Event::MediaBytes(path, result)
                        } else {
                            Event::MediaUrl(path, url)
                        };
                        let _ = events.send(event);
                    });
                }
                Request::LoadOlder(thread, cursor) => {
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let result = older_page(&endpoint, &thread, &cursor).await;
                        let _ = events.send(Event::OlderPage { thread, cursor, result });
                    });
                }
                Request::ReadFile { cwd, path, line } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = ReadFileInput {
                            cwd: cwd.clone(),
                            relative_path: path.clone(),
                        };
                        let result = connection
                            .call::<ReadFileResult>(READ_FILE, input)
                            .await
                            .map_err(|error| {
                                let message = error.to_string();
                                match &error {
                                    RpcError::Failed(value) => {
                                        ReadFileError::from_server(value, message)
                                    }
                                    _ => ReadFileError {
                                        failure: None,
                                        message,
                                    },
                                }
                            });
                        let _ = events.send(Event::FileRead {
                            cwd,
                            path,
                            line,
                            result,
                        });
                    });
                }
                Request::TurnDiff(thread, range) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = GetTurnDiffInput {
                            thread_id: thread.clone(),
                            from_turn_count: range.0,
                            to_turn_count: range.1,
                        };
                        let result = connection
                            .call::<TurnDiff>(GET_TURN_DIFF, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::TurnDiff { thread, range, result });
                    });
                }
                Request::RefreshLimits => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let call = connection.call::<serde_json::Value>(
                            REFRESH_PROVIDERS,
                            RefreshProvidersInput::limits(),
                        );
                        let result = match tokio::time::timeout(LIMITS_TIMEOUT, call).await {
                            Ok(answer) => answer.map(drop).map_err(|error| error.to_string()),
                            Err(_) => Err("Refreshing usage limits timed out.".to_owned()),
                        };
                        let _ = events.send(Event::LimitsRefreshed(result));
                    });
                }
                Request::RefreshProviders(instance) => {
                    refresh_providers(&connection, events, RefreshProvidersInput::status(instance));
                }
                Request::RecheckSignIn(instance) => {
                    refresh_providers(&connection, events, RefreshProvidersInput::sign_in(instance));
                }
                Request::RefreshProvider(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<serde_json::Value>(REFRESH_PROVIDERS, input)
                            .await
                            .map(drop)
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::CheckClaudeAccount(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<CheckedClaudeAccount>(CHECK_CLAUDE_ACCOUNT, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::ConsumeResetCredit(input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ConsumeResetCreditResult>(CONSUME_RESET_CREDIT, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::ResetCreditUsed(result));
                    });
                }
                Request::UpdateSettings(input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ServerSettings>(UPDATE_SETTINGS, input)
                            .await;
                        let event = match result {
                            Ok(settings) => Event::Settings(settings),
                            Err(error) => Event::CommandFailed(
                                Refused::request(Attempt::Change, None),
                                error.to_string(),
                            ),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::McpSignInStart(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<McpSignInStartResult>(MCP_SIGN_IN_START, input)
                            .await
                            .map_err(|error| sign_in_error(&error));
                        let _ = reply.send(result);
                    });
                }
                Request::McpSignInComplete(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<McpSignInCompleteResult>(MCP_SIGN_IN_COMPLETE, input)
                            .await
                            .map_err(|error| sign_in_error(&error));
                        let _ = reply.send(result);
                    });
                }
                Request::ResolvePullRequestRef(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ResolvePullRequestResult>(GIT_RESOLVE_PULL_REQUEST, input)
                            .await
                            .map(|result| result.pull_request)
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::PreparePullRequestThread(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<PreparePullRequestThreadResult>(
                                GIT_PREPARE_PULL_REQUEST_THREAD,
                                input,
                            )
                            .await
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::SearchEntries { cwd, query } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = SearchEntriesInput {
                            cwd: cwd.clone(),
                            query: query.clone(),
                            limit: tern_core::file_picker::RESULT_LIMIT,
                            kind: Some(EntryKind::File),
                        };
                        let result = connection
                            .call::<SearchEntriesResult>(SEARCH_ENTRIES, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::Entries { cwd, query, result });
                    });
                }
                Request::SearchContents(ticket, input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    _content_search = Some(AbortOnDrop(tokio::spawn(async move {
                        let result = connection
                            .call::<SearchContentsResult>(SEARCH_CONTENTS, input)
                            .await;
                        let _ = events.send(Event::ContentsFound { ticket, result });
                    })));
                }
                Request::CancelContentSearch => _content_search = None,
                Request::FindRefs(cwd, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let input = ListRefsInput {
                            cwd,
                            limit: Some(LIST_REFS_MAX_LIMIT),
                        };
                        let result = connection
                            .call::<ListRefsResult>(VCS_LIST_REFS, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::GitStatus { request, cwd, local_only } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = StatusInput { cwd: cwd.clone(), local_only };
                        let result = connection
                            .call::<VcsStatus>(VCS_REFRESH_STATUS, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::GitStatus { request, cwd, local_only, result });
                    });
                }
                Request::RunGitAction(input) => {
                    let action_id = input.action_id.clone();
                    let mut steps = match connection
                        .subscribe::<ActionProgressEvent>(GIT_RUN_STACKED_ACTION, input)
                    {
                        Ok(steps) => steps,
                        Err(error) => return error.to_string(),
                    };
                    let events = events.clone();
                    tokio::spawn(async move {
                        let mut error = None;
                        while let Some(step) = steps.next().await {
                            match step {
                                Ok(step) => {
                                    let _ = events.send(Event::GitProgress(step));
                                }
                                // A step tern cannot read leaves the rest to follow.
                                Err(RpcError::Decode(reason)) => {
                                    eprintln!("skipped a Git action step: {reason}");
                                }
                                Err(reason) => error = Some(reason.to_string()),
                            }
                        }
                        let _ = events.send(Event::GitActionEnded { action_id, error });
                    });
                }
                Request::SwitchRef { cwd, ref_name } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<SwitchRefResult>(VCS_SWITCH_REF, SwitchRefInput { cwd, ref_name })
                            .await
                            .map(|result| result.ref_name)
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::CheckedOut(result));
                    });
                }
                Request::CreateRef { cwd, ref_name } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = CreateRefInput {
                            cwd,
                            ref_name,
                            switch_ref: true,
                        };
                        let result = connection
                            .call::<CreateRefResult>(VCS_CREATE_REF, input)
                            .await
                            .map(|result| Some(result.ref_name))
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::CheckedOut(result));
                    });
                }
                Request::SearchThreads(query) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = SearchThreadsInput {
                            query: query.clone(),
                        };
                        let matches = connection
                            .call::<SearchThreadsResult>(SEARCH_THREADS, input)
                            .await
                            .map(|result| result.matches)
                            .unwrap_or_default();
                        let _ = events.send(Event::SearchResults(query, matches));
                    });
                }
                Request::GetTurnItem(thread, item) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = GetTurnItemInput {
                            thread_id: thread.clone(),
                            item_id: item,
                        };
                        match connection.call::<GetTurnItemResult>(GET_TURN_ITEM, input).await {
                            Ok(GetTurnItemResult { item: Some(item) }) => {
                                let _ = events.send(Event::TurnItem(thread, Box::new(item)));
                            }
                            // The item is gone, and so is its row.
                            Ok(GetTurnItemResult { item: None }) => {}
                            Err(error) => {
                                let refused = Refused::request(Attempt::Action, Some(thread));
                                let _ =
                                    events.send(Event::CommandFailed(refused, error.to_string()));
                            }
                        }
                    });
                }
                Request::MutateProject(mutation) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let attempt = match &mutation {
                        ProjectMutation::Rename { .. }
                        | ProjectMutation::ChangeFolder { .. }
                        | ProjectMutation::UpdateThreadDefaults { .. } => Attempt::Change,
                        ProjectMutation::Create { .. } | ProjectMutation::Delete { .. } => {
                            Attempt::Action
                        }
                    };
                    tokio::spawn(async move {
                        let result = connection
                            .call::<serde_json::Value>(PROJECTS_MUTATE, mutation)
                            .await;
                        if let Err(error) = result {
                            let refused = Refused::request(attempt, None);
                            let _ =
                                events.send(Event::CommandFailed(refused, error.to_string()));
                        }
                    });
                }
                Request::Launch(mut launch, images) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let message = launch.initial_message.message_id.clone();
                        let thread = launch.thread_id.clone();
                        let stored = persist(&connection, &endpoint, images).await;
                        match stored {
                            Ok((stored, records)) => {
                                let message = &mut launch.initial_message;
                                message.attachments = stored;
                                add_records(&mut message.context, records);
                            }
                            Err(error) => {
                                let _ = events.send(Event::SendFailed(message, thread, error.into()));
                                return;
                            }
                        }
                        let event = match connection
                            .call::<LaunchResult>(LAUNCH_THREAD, launch)
                            .await
                        {
                            Ok(result) => Event::Launched(result.thread_id),
                            Err(error) => Event::SendFailed(message, thread, error.into()),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::Dispatch(mut command, images, before) => {
                    // Run beside the streams, so a slow command holds up no update.
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        // A message that does not go says so by its id, so
                        // the composer can take it back.
                        let message = match &command {
                            Command::MessageDispatch {
                                message_id,
                                thread_id,
                                ..
                            } => Some((message_id.clone(), thread_id.clone())),
                            // A new subagent's first message, under the id its command names.
                            Command::SubagentStart { command_id, .. } => Some((
                                started_subagent_message(command_id),
                                started_subagent_thread(command_id),
                            )),
                            _ => None,
                        };
                        let refused = Refused::of(&command);
                        let id = command.id().clone();
                        let failed = |error: String| match &message {
                            Some((message, thread)) => {
                                Event::SendFailed(message.clone(), thread.clone(), error.into())
                            }
                            None => Event::CommandFailed(refused.clone(), error),
                        };
                        if let Command::MessageDispatch {
                            attachments,
                            context,
                            ..
                        } = &mut command
                        {
                            let stored = persist(&connection, &endpoint, images).await;
                            match stored {
                                Ok((stored, records)) => {
                                    *attachments = stored;
                                    add_records(context, records);
                                }
                                Err(error) => {
                                    let _ = events.send(failed(error));
                                    return;
                                }
                            }
                        }
                        for first in before {
                            let result = connection
                                .call::<DispatchResult>(DISPATCH_COMMAND, first)
                                .await;
                            if let Err(error) = result {
                                let _ = events.send(failed(error.to_string()));
                                return;
                            }
                        }
                        let result = connection
                            .call::<DispatchResult>(DISPATCH_COMMAND, command)
                            .await;
                        let event = match result {
                            Ok(DispatchResult { sequence }) => Event::CommandTaken(id, sequence),
                            Err(error) => failed(error.to_string()),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::Answer(mut command, attached) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    let refused = Refused::of(&command);
                    let id = command.id().clone();
                    tokio::spawn(async move {
                        if let Command::RuntimeRequestRespond {
                            attachments_by_question_id,
                            ..
                        } = &mut command
                        {
                            let mut by_question = BTreeMap::new();
                            for (question, outgoing) in attached {
                                // Uploaded as a message's are; the answer
                                // claims them.
                                let stored = persist(&connection, &endpoint, outgoing).await;
                                match stored {
                                    Ok((stored, _)) if !stored.is_empty() => {
                                        by_question.insert(question, stored);
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        let _ = events.send(Event::CommandFailed(refused, error));
                                        return;
                                    }
                                }
                            }
                            if !by_question.is_empty() {
                                *attachments_by_question_id = Some(by_question);
                            }
                        }
                        let result = connection
                            .call::<DispatchResult>(DISPATCH_COMMAND, command)
                            .await;
                        let event = match result {
                            Ok(DispatchResult { sequence }) => Event::CommandTaken(id, sequence),
                            Err(error) => Event::CommandFailed(refused, error.to_string()),
                        };
                        let _ = events.send(event);
                    });
                }
            },
        }
    }
}

/// Adds the records of a message's attachment chips to its context.
fn add_records(context: &mut Option<MessageContext>, records: Vec<ContextRecord>) {
    if records.is_empty() {
        return;
    }
    context
        .get_or_insert(MessageContext {
            version: 1,
            records: Vec::new(),
        })
        .records
        .extend(records);
}

/// Uploads what goes with a message and returns what the message carries, in
/// the order it was attached, with the records of its chips. Each image or
/// file goes to a URL the server hands out, as upstream does when the server
/// takes uploads: inline, an image rides the connection as one frame a third
/// larger than itself, and everything else on it waits behind that frame.
/// Nothing to upload is nothing to attach.
async fn persist(
    connection: &Connection,
    endpoint: &Endpoint,
    outgoing: Vec<Outgoing>,
) -> Result<(Vec<serde_json::Value>, Vec<ContextRecord>), String> {
    let (attachments, chips): (Vec<Arc<Attachment>>, Vec<_>) = outgoing
        .into_iter()
        .map(|outgoing| (outgoing.attachment, outgoing.chip))
        .unzip();
    let mut stored = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        stored.push(upload(connection, endpoint, attachment).await?);
    }
    let records = context_records(chips, &stored);
    Ok((stored, records))
}

/// Fetches the bytes of the stored attachment `id` from the URL the server
/// hands out for it.
async fn attachment_bytes(
    connection: &Connection,
    endpoint: &Endpoint,
    id: &str,
) -> Result<Vec<u8>, String> {
    let url = asset_url(connection, endpoint, CreateAssetUrlInput::attachment(id))
        .await
        .map_err(|error| error.to_string())?;
    asset_bytes(url, endpoint, ATTACHMENT_LIMIT).await
}

/// The full URL the server signs for an asset.
async fn asset_url(
    connection: &Connection,
    endpoint: &Endpoint,
    input: CreateAssetUrlInput,
) -> Result<String, RpcError> {
    let url: AssetUrl = connection.call(CREATE_ASSET_URL, input).await?;
    Ok(format!(
        "{}{}",
        http_origin(&endpoint.origin),
        url.relative_url
    ))
}

/// Fetches the bytes at an asset URL, at most `limit` of them.
async fn asset_bytes(target: String, endpoint: &Endpoint, limit: u64) -> Result<Vec<u8>, String> {
    let token = endpoint.bearer_token.clone();
    // ureq blocks, so the request runs off the runtime's threads.
    tokio::task::spawn_blocking(move || {
        let agent = transport::agent(&target).map_err(|error| error.to_string())?;
        let agent: ureq::Agent = agent.build().into();
        let mut response = agent
            .get(&target)
            .header("authorization", &format!("Bearer {token}"))
            .call()
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Uploads a file and returns the attachment that names it.
async fn upload(
    connection: &Connection,
    endpoint: &Endpoint,
    attachment: Arc<Attachment>,
) -> Result<serde_json::Value, String> {
    let name = attachment.name().to_owned();
    let (input, image) = match &*attachment {
        Attachment::Image(image) => (
            CreateUploadUrlInput::image(image),
            Some(image_bytes(image).ok_or_else(|| format!("{name}: the image could not be read"))?),
        ),
        Attachment::File(file) => (CreateUploadUrlInput::file(file), None),
    };
    let url: UploadUrl = connection
        .call(CREATE_UPLOAD_URL, input)
        .await
        .map_err(|error| format!("{name}: {error}"))?;
    let target = format!("{}{}", http_origin(&endpoint.origin), url.relative_url);
    let token = endpoint.bearer_token.clone();
    // ureq blocks, so the upload runs off the runtime's threads.
    let attachment = tokio::task::spawn_blocking(move || {
        let (mime_type, bytes) = match &*attachment {
            Attachment::Image(upload) => (&upload.mime_type, image.as_deref().unwrap_or_default()),
            Attachment::File(file) => (&file.mime_type, &file.bytes[..]),
        };
        let agent = transport::agent(&target).map_err(|error| format!("{name}: {error}"))?;
        let agent: ureq::Agent = agent.build().into();
        let response = agent
            .post(&target)
            .header("authorization", &format!("Bearer {token}"))
            .header("content-type", mime_type)
            .send(bytes)
            .map_err(|error| format!("{name}: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("{name}: the upload answered {}", response.status()));
        }
        Ok(attachment)
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(match &*attachment {
        Attachment::Image(image) => image_attachment(&url.attachment_id, image),
        Attachment::File(file) => file_attachment(&url.attachment_id, file),
    })
}

/// The bytes of an image the composer read into a data URL.
fn image_bytes(image: &ImageUpload) -> Option<Vec<u8>> {
    let (_, data) = image.data_url.split_once(";base64,")?;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// Reads the page of `thread` before `cursor`. The server serves it over
/// HTTP only.
async fn older_page(
    endpoint: &Endpoint,
    thread: &ThreadId,
    cursor: &str,
) -> Result<ThreadHistoryPage, String> {
    let mut target =
        url::Url::parse(&http_origin(&endpoint.origin)).map_err(|error| error.to_string())?;
    // A delegated ID can contain literal %3A. The server decodes the segment once.
    target
        .path_segments_mut()
        .map_err(|()| "invalid server origin")?
        .pop_if_empty()
        .extend([
            "api",
            "orchestration",
            "threads",
            thread.as_str(),
            THREAD_HISTORY_PATH,
        ]);
    let token = endpoint.bearer_token.clone();
    let cursor = cursor.to_owned();
    // ureq blocks, so the request runs off the runtime's threads.
    tokio::task::spawn_blocking(move || {
        let agent = transport::agent(target.as_str()).map_err(|error| error.to_string())?;
        let agent: ureq::Agent = agent.timeout_global(Some(HISTORY_TIMEOUT)).build().into();
        let mut response = agent
            .get(target.as_str())
            .query("cursor", &cursor)
            .header("authorization", &format!("Bearer {token}"))
            .header(
                ORCHESTRATION_PROTOCOL_HEADER,
                &tern_protocol::ORCHESTRATION_PROTOCOL_VERSION.to_string(),
            )
            .header(
                tern_protocol::thread::FORMER_ORCHESTRATION_PROTOCOL_HEADER,
                &tern_protocol::ORCHESTRATION_PROTOCOL_VERSION.to_string(),
            )
            .call()
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(HISTORY_LIMIT)
            .read_to_vec()
            .map_err(|error| error.to_string())?;
        serde_json::from_slice(&body).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The HTTP origin of a server tern reaches at `origin` over WebSocket.
/// Asks the server to check providers again with `input`. The end arrives
/// as [`Event::ProvidersRefreshed`].
fn refresh_providers(connection: &Connection, events: &Sink<Event>, input: RefreshProvidersInput) {
    let connection = connection.clone();
    let events = events.clone();
    tokio::spawn(async move {
        let result = connection
            .call::<serde_json::Value>(REFRESH_PROVIDERS, input)
            .await
            .map(drop)
            .map_err(|error| error.to_string());
        let _ = events.send(Event::ProvidersRefreshed(result));
    });
}

fn http_origin(origin: &str) -> String {
    origin
        .trim_end_matches('/')
        .replacen("wss://", "https://", 1)
        .replacen("ws://", "http://", 1)
}

/// Forwards the prompt suggestions of `thread` until the returned task is
/// dropped. A server without suggestions ends the stream, which is fine.
fn follow_suggestions(
    connection: &Connection,
    events: &Sink<Event>,
    thread: Option<&ThreadId>,
) -> Option<AbortOnDrop> {
    let thread = thread?.clone();
    let input = SubscribePromptSuggestionInput {
        thread_id: thread.clone(),
    };
    let mut stream = connection
        .subscribe::<Option<PromptSuggestion>>(SUBSCRIBE_PROMPT_SUGGESTION, input)
        .ok()?;
    let events = events.clone();
    let _ = events.send(Event::PromptSuggestion(thread.clone(), None));
    Some(AbortOnDrop(tokio::spawn(async move {
        while let Some(Ok(suggestion)) = stream.next().await {
            let _ = events.send(Event::PromptSuggestion(thread.clone(), suggestion));
        }
    })))
}

/// Forwards the sign-in and install states of `instances` until the
/// returned tasks are dropped. A provider the server does not set up
/// refuses its streams, which leaves it without a state.
fn follow_provider_setup(
    connection: &Connection,
    events: &Sink<Event>,
    instances: &[String],
) -> Vec<AbortOnDrop> {
    let mut tasks = Vec::new();
    for instance in instances {
        let input = SetupInput {
            instance_id: instance.clone(),
        };
        if let Ok(mut stream) = connection.subscribe::<AuthState>(AUTH_SUBSCRIBE, &input) {
            let (events, instance) = (events.clone(), instance.clone());
            tasks.push(AbortOnDrop(tokio::spawn(async move {
                while let Some(Ok(state)) = stream.next().await {
                    let _ = events.send(Event::ProviderAuth(instance.clone(), state));
                }
            })));
        }
        if let Ok(mut stream) = connection.subscribe::<InstallState>(INSTALL_SUBSCRIBE, &input) {
            let (events, instance) = (events.clone(), instance.clone());
            tasks.push(AbortOnDrop(tokio::spawn(async move {
                while let Some(Ok(state)) = stream.next().await {
                    let _ = events.send(Event::ProviderInstall(instance.clone(), state));
                }
            })));
        }
    }
    tasks
}

/// Takes a step of setting a provider up and passes on the state the server
/// answers with, so the card shows it before the stream does.
async fn provider_setup(
    connection: &Connection,
    events: &Sink<Event>,
    call: SetupCall,
) -> Result<(), String> {
    async fn auth(
        connection: &Connection,
        events: &Sink<Event>,
        tag: &str,
        input: serde_json::Value,
    ) -> Result<(), String> {
        let state = connection
            .call::<AuthState>(tag, input)
            .await
            .map_err(|error| sign_in_error(&error))?;
        let _ = events.send(Event::ProviderAuth(state.instance_id.clone(), state));
        Ok(())
    }
    async fn install(
        connection: &Connection,
        events: &Sink<Event>,
        tag: &str,
        instance: String,
        input: serde_json::Value,
    ) -> Result<(), String> {
        let state = connection
            .call::<InstallState>(tag, input)
            .await
            .map_err(|error| sign_in_error(&error))?;
        let _ = events.send(Event::ProviderInstall(instance, state));
        Ok(())
    }
    let value = |input: Result<serde_json::Value, serde_json::Error>| {
        input.map_err(|error| error.to_string())
    };
    use serde_json::to_value;
    match call {
        SetupCall::SignIn(input) => {
            auth(connection, events, AUTH_START, value(to_value(input))?).await
        }
        SetupCall::Respond(input) => {
            auth(connection, events, AUTH_RESPOND, value(to_value(input))?).await
        }
        SetupCall::CancelSignIn(input) => {
            auth(connection, events, AUTH_CANCEL, value(to_value(input))?).await
        }
        SetupCall::RemoveAccount(input) => {
            auth(
                connection,
                events,
                AUTH_REMOVE_METHOD,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::SignOut(input) => {
            auth(connection, events, AUTH_LOGOUT, value(to_value(input))?).await
        }
        SetupCall::Install(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_START,
                instance,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::CancelInstall(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_CANCEL,
                instance,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::RemoveInstall(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_REMOVE,
                instance,
                value(to_value(input))?,
            )
            .await
        }
    }
}

/// The next item of the config stream, or forever none when there is none.
async fn next_config(
    config: &mut Option<Subscription<ConfigStreamEvent>>,
) -> Option<Result<ConfigStreamEvent, RpcError>> {
    if let Some(stream) = config {
        if let Some(item) = stream.next().await {
            return Some(item);
        }
        // An ended stream answers no more; wait on the others.
        *config = None;
    }
    std::future::pending().await
}

/// The next device state, or forever none when there is no stream.
async fn next_scheduled(
    stream: &mut Option<Subscription<ScheduledTaskList>>,
) -> Option<Result<ScheduledTaskList, RpcError>> {
    if let Some(lists) = stream {
        if let Some(list) = lists.next().await {
            return Some(list);
        }
        *stream = None;
    }
    std::future::pending().await
}

/// A task that stops when its handle goes, so a stream it reads closes too.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn follow(
    connection: &Connection,
    thread: Option<&ThreadId>,
) -> Result<Option<Subscription<ThreadStreamItem>>, RpcError> {
    thread
        .map(|id| {
            let input = SubscribeThreadInput {
                thread_id: id.clone(),
                after_sequence: None,
                request_completion_marker: Some(true),
                // A long thread opens with its recent rows; older ones load on scroll.
                accept_bounded_snapshot: Some(true),
                // The message rail shows the questions of all of it.
                accept_questions: Some(true),
            };
            connection.subscribe(SUBSCRIBE_THREAD, input)
        })
        .transpose()
}

/// Hands an item of `id`'s stream to the UI. A stream the server refused or
/// ended closes alone, as it does for a thread that no longer exists, and
/// `Err` says why the whole connection ended.
fn forward_thread_item(
    id: Option<&ThreadId>,
    item: Option<Result<ThreadStreamItem, RpcError>>,
    stream: &mut Option<Subscription<ThreadStreamItem>>,
    events: &Sink<Event>,
) -> Result<(), String> {
    let Some(id) = id.cloned() else {
        return Ok(());
    };
    match item {
        Some(Ok(item)) => {
            let _ = events.send(Event::Thread(id, item));
        }
        Some(Err(RpcError::Decode(error))) => eprintln!("skipped a thread item: {error}"),
        Some(Err(error @ RpcError::Closed(_))) => return Err(error.to_string()),
        // The connection is fine.
        Some(Err(error)) => {
            *stream = None;
            let _ = events.send(Event::ThreadClosed(id, error.to_string()));
        }
        None => {
            *stream = None;
            let reason = "the server ended the thread stream".to_owned();
            let _ = events.send(Event::ThreadClosed(id, reason));
        }
    }
    Ok(())
}

/// The next item of the open thread's stream. Waits forever while no thread
/// is open, so the caller's `select!` only hears from the other sources.
async fn next(
    thread: &mut Option<Subscription<ThreadStreamItem>>,
) -> Option<Result<ThreadStreamItem, RpcError>> {
    match thread {
        Some(thread) => thread.next().await,
        None => std::future::pending().await,
    }
}

/// What a failed MCP sign-in or provider setup says: the server's `detail`,
/// which is safe to show and never holds the address or a code, else the
/// error.
fn sign_in_error(error: &RpcError) -> String {
    match error {
        RpcError::Failed(value) => value
            .get("detail")
            .and_then(serde_json::Value::as_str)
            .filter(|detail| !detail.trim().is_empty())
            .map_or_else(|| error.to_string(), str::to_owned),
        error => error.to_string(),
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn startup_failures_do_not_start_a_server() {
        for fail_runtime in [true, false] {
            let runtime = if fail_runtime {
                Err(std::io::Error::other("runtime"))
            } else {
                tokio::runtime::Builder::new_current_thread().build()
            };
            let result = Backend::start_with(
                Endpoint {
                    origin: "ws://127.0.0.1:3773".into(),
                    bearer_token: "fake".into(),
                },
                || panic!("must not resolve a route"),
                watch::channel(Presence::new(true, true, Instant::now())).1,
                Sink::new(&mpsc::unbounded_channel().0, |event| event),
                runtime,
                |_| Err(std::io::Error::other("thread")),
            );
            assert_eq!(
                result.unwrap_err().to_string(),
                if fail_runtime { "runtime" } else { "thread" }
            );
        }
    }

    #[tokio::test]
    async fn the_worker_stops_when_the_window_goes_away() {
        let (_sender, route) = watch::channel(Route::Deciding);
        let (to, events) = mpsc::unbounded_channel();
        let backend = Backend::start(
            Endpoint {
                origin: "ws://127.0.0.1:3773".into(),
                bearer_token: "fake".into(),
            },
            || route,
            watch::channel(Presence::new(true, true, Instant::now())).1,
            Sink::new(&to, |event| event),
        )
        .unwrap();
        drop(events);
        tokio::time::timeout(Duration::from_secs(5), backend.requests.closed())
            .await
            .unwrap();
    }

    #[test]
    fn feature_state_is_separate_for_each_type() {
        let mut features = Features::default();
        *features.get::<usize>() = 42;
        features.get::<String>().push_str("kept");
        assert_eq!(*features.get::<usize>(), 42);
        assert_eq!(features.get::<String>(), "kept");
    }
}

#[cfg(test)]
mod finish_tests;

#[cfg(test)]
mod history_tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn older_pages_keep_the_delegated_thread_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint {
            origin: format!("ws://{}", listener.local_addr().unwrap()),
            bearer_token: "fake".into(),
        };
        let thread = ThreadId("mcp:child%3Aparent/part?#".into());
        let server = async {
            for cursor in ["first", "second"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut socket).lines();
                assert_eq!(
                    lines.next_line().await.unwrap().unwrap(),
                    format!(
                        "GET /api/orchestration/threads/mcp:child%253Aparent%2Fpart%3F%23/history?cursor={cursor} HTTP/1.1"
                    )
                );
                while lines
                    .next_line()
                    .await
                    .unwrap()
                    .is_some_and(|line| !line.is_empty())
                {}
                let body = if cursor == "first" {
                    r#"{"items":[],"nextCursor":"second","hasMoreHistory":true}"#
                } else {
                    r#"{"items":[],"nextCursor":null,"hasMoreHistory":false}"#
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        };
        let client = async {
            let page = older_page(&endpoint, &thread, "first").await.unwrap();
            let last = older_page(&endpoint, &thread, &page.next_cursor.unwrap())
                .await
                .unwrap();
            assert!(!last.has_more_history);
        };
        tokio::join!(server, client);
    }
}

#[cfg(test)]
mod answer_tests {
    use serde_json::json;
    use tern_core::command::rename_thread;

    use super::workflows::tests::connected;
    use super::*;

    /// What a command without an answer waits for is over with the connection
    /// too, so nothing waits for good.
    #[tokio::test]
    async fn each_command_is_told_taken_or_failed_by_its_id() {
        let (connection, mut server) = connected().await;
        let endpoint = Endpoint {
            origin: "ws://127.0.0.1:3773".into(),
            bearer_token: "fake".into(),
        };
        let commands = ["taken", "refused", "lost"].map(|title| {
            let Some(command) = rename_thread(ThreadId("a".into()), "", title) else {
                panic!("a new title is a command");
            };
            command
        });
        let (requests, mut requested) = mpsc::unbounded_channel();
        for command in &commands {
            let request = Request::Dispatch(command.clone(), Vec::new(), Vec::new());
            requests.send(request).unwrap();
        }
        let (to, mut told) = mpsc::unbounded_channel();
        let events = Sink::new(&to, |event| event);
        let serve = async move {
            for _ in 0..commands.len() {
                let request = loop {
                    let request = server.heard().await;
                    if request["tag"] == DISPATCH_COMMAND {
                        break request;
                    }
                };
                let exit = match request["payload"]["title"].as_str().unwrap() {
                    "taken" => json!({"_tag": "Success", "value": {"sequence": 7}}),
                    "refused" => json!({
                        "_tag": "Failure",
                        "cause": [{"_tag": "Fail", "error": {"message": "no"}}],
                    }),
                    _ => continue,
                };
                server.exit(&request["id"], exit).await;
            }
            commands.map(|command| command.id().clone())
        };
        let (live, _) = watch::channel(None);
        let mut features = Features::default();
        let id = Arc::new(());
        let (mut open, mut side, mut run) = (None, None, None);
        let (mut follows, mut connects, mut setup) = (Vec::new(), Vec::new(), Vec::new());
        // The server goes once it heard all three, which ends the session.
        let (_, [taken, refused, lost]) = tokio::join!(
            session(
                connection,
                &id,
                &live,
                &endpoint,
                &events,
                &mut requested,
                &mut open,
                &mut side,
                &mut run,
                &mut features,
                &mut follows,
                &mut connects,
                &mut setup,
            ),
            serve,
        );
        drop((to, events));
        let mut answers = HashMap::new();
        while let Some(event) = told.recv().await {
            match event {
                Event::CommandTaken(command, sequence) => {
                    answers.insert(command, Some(sequence));
                }
                Event::CommandFailed(failed, _) => {
                    answers.insert(failed.command.unwrap(), None);
                }
                _ => {}
            }
        }
        let expected = [(taken, Some(7)), (refused, None), (lost, None)];
        assert_eq!(answers, HashMap::from(expected));
    }
}
