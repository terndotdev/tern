use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use tern_core::{Answer, Asked, Instant, Kept, Memo, Shell, Ticket, Unique};
use tern_l10n::Locale;
use tern_notifications::coordination::WorkerNotifier;
use tern_notifications::workflows::{News, Waiting, WorkflowNotifier};
use tern_notifications::{Ask, Notifier};
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::{ProjectId, RunId, ThreadId};
use tern_protocol::server::{FavoriteChange, ServerConfig, ServerProvider, ServerSettings};
use tern_protocol::shell::{ProjectShell, ShellStreamItem, ThreadShell};
use tern_providers::claude_accounts::LimitedRuns;
use tern_providers::claude_homes;
use tern_providers::model_picker;
use tern_providers::models::Models;
use tern_providers::setup::{self, Progress, SetupState};
use tern_scheduled::server::ScheduledState;
use tern_sidebar::no_project;
use tern_terminal::Sessions;

use super::connected::Connected;
use super::files::Reads;
use super::terminals::{TerminalId, TerminalKey, Terminals};
use super::workflows::OfWorkflows;
use super::{Out, Request};

mod limits;
mod listed;
mod rows;
#[cfg(test)]
mod tests;

pub(super) use limits::Access;
use limits::Limits;
pub use limits::{AccessId, LimitsChange, LimitsRequest};
pub(super) use listed::AroundLists;
use listed::Listed;
use rows::Rows;
pub(super) use rows::Touched;

/// One following of a server, from when the window starts it until it lets go. A
/// server paired again gets another, so what the one before still sends reaches
/// nobody. A connection that drops and comes back by itself keeps its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServerId(Unique);

impl ServerId {
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }

    /// Tells this following of the server apart where the state is not known.
    pub(super) fn followed(self) -> Unique {
        self.0
    }
}

/// Whether `item` can change a server's projects, not its threads alone.
pub(super) fn is_of_projects(item: &ShellStreamItem) -> bool {
    matches!(
        item,
        ShellStreamItem::Snapshot { .. }
            | ShellStreamItem::ProjectUpdated { .. }
            | ShellStreamItem::ProjectRemoved { .. }
    )
}

/// A project that the user pointed at another folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMoved {
    pub project: ProjectId,
    pub old: String,
    pub new: String,
}

/// How the connection to a server is. One that refused its session is not here:
/// the window drops the server at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    /// It is down, with the reason. The backend keeps trying.
    Disconnected(String),
    /// It is on another computer with no encryption, so tern does not dial it.
    Unencrypted,
}

/// How a server is, in short, as the sidebar says it beside its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerStatus<'a> {
    Connecting,
    /// It is connected, and its threads are still on their way.
    Loading,
    Connected,
    /// It is down for this reason, and is tried again.
    Disconnected(&'a str),
    /// tern does not dial it ([`Link::Unencrypted`]).
    Unencrypted,
}

/// What lasts until the window no longer follows the server, or pairs with it
/// again.
pub struct Server {
    id: ServerId,
    /// The session token, to tell a refused one from the one saved.
    token: String,
    link: Link,
    /// Its projects and threads, which stay while the connection is down.
    rows: Rows,
    /// How the sidebar lists them.
    listed: Listed,
    /// What it can run, once it said.
    config: Kept<Option<ServerConfig>>,
    /// What its providers offer, worked out from the config while it is on screen.
    models: Memo<Kept<Option<ServerConfig>>, Models>,
    /// Another one each time its settings come, also the same ones again: a
    /// question about them that was open before counts no more.
    settings_revision: Unique,
    /// Decides when its threads notify. What it holds back outlives a connection,
    /// but not the time until it is due.
    notifier: Notifier,
    /// Decides when its workflow runs and the agents of their steps notify.
    workflow_notifier: WorkflowNotifier,
    /// Decides when the workers of its coordinators notify that the thread lists
    /// leave out.
    worker_notifier: WorkerNotifier,
    /// How far the sign-in and the install of its provider instances are, by
    /// instance id.
    provider_setup: Kept<HashMap<String, SetupState>>,
    /// Its provider instances, by their id.
    registrations: HashMap<String, Registration>,
    /// The provider instances it checks for a card, until it answers. A connection
    /// that drops takes the answer along, which ends the check too.
    checked: Kept<HashMap<String, Asked<()>>>,
    /// The terminals of its threads, which run on while the connection is down.
    terminals: Terminals,
    limits: Limits,
    /// Its devices and which thread has which open, once it said. They stay while the
    /// connection is down.
    devices: Option<Kept<DeviceServiceState>>,
    /// The files it was asked to read for a panel.
    reads: Reads,
    /// Its Claude runs that a usage limit stopped, as its threads last said.
    limited_runs: LimitedRuns,
    workflows: OfWorkflows,
    scheduled: Kept<ScheduledState>,
    /// What was last asked of it for as long as it is followed. The backend asks
    /// again by itself on the next connection.
    followed: Followed,
    /// `Some` while [`Self::link`] is [`Link::Connected`].
    connected: Option<Connected>,
}

/// A provider instance as the user set it up. One that is removed and made again is another,
/// though it is the same in all: what they were asked about the first says nothing of it.
struct Registration {
    id: Unique,
    settings: Option<serde_json::Value>,
    /// `None` while the server does not list it.
    driver: Option<Option<String>>,
}

/// How the providers of a server are: another value whenever something may be another that
/// the settings show of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvidersAsOf {
    server: ServerId,
    connection: Option<Unique>,
    config: Unique,
    setup: Unique,
    checked: Unique,
}

/// As of when a scheduled task and a run of a workflow are offered what there is: another
/// value whenever that may be another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskChoicesAsOf {
    server: ServerId,
    connected: bool,
    config: Unique,
    /// The projects, and the threads that the latest runs went to.
    rows: Unique,
    tasks: Unique,
    /// The options that the user last chose for each model.
    options: Unique,
}

/// What the window follows on a server while it is on screen. It is worked out
/// anew after each input and asked for where it differs.
struct Followed {
    /// The provider instances the server sets up itself.
    setup: Vec<String>,
    /// The thread of the main conversation, whose items it streams.
    conversation: Option<ThreadId>,
    /// The thread of the one beside it.
    beside: Option<ThreadId>,
}

impl Server {
    pub(super) fn new(id: ServerId, token: String) -> Self {
        Self {
            id,
            token,
            link: Link::Connecting,
            rows: Rows::new(),
            listed: Listed::new(),
            config: Kept::new(None),
            models: Memo::new(|config| {
                config
                    .get()
                    .as_ref()
                    .map_or_else(Models::default, Models::of)
            }),
            settings_revision: Unique::fresh(),
            notifier: Notifier::default(),
            workflow_notifier: WorkflowNotifier::default(),
            worker_notifier: WorkerNotifier::default(),
            provider_setup: Kept::default(),
            registrations: HashMap::new(),
            checked: Kept::default(),
            terminals: Terminals::new(),
            limits: Limits::new(),
            devices: None,
            reads: Reads::none(),
            limited_runs: LimitedRuns::default(),
            workflows: OfWorkflows::new(),
            scheduled: Kept::default(),
            followed: Followed {
                setup: Vec::new(),
                conversation: None,
                beside: None,
            },
            connected: None,
        }
    }

    pub fn id(&self) -> ServerId {
        self.id
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn link(&self) -> &Link {
        &self.link
    }

    pub fn status(&self) -> ServerStatus<'_> {
        match &self.link {
            Link::Connecting => ServerStatus::Connecting,
            Link::Connected if self.shell().synchronized => ServerStatus::Connected,
            Link::Connected => ServerStatus::Loading,
            Link::Disconnected(reason) => ServerStatus::Disconnected(reason),
            Link::Unencrypted => ServerStatus::Unencrypted,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.link == Link::Connected
    }

    /// Whether it said what it can run since the connection to it is up.
    pub(super) fn is_configured(&self) -> bool {
        let connected = self.connected.as_ref();
        connected.is_some_and(Connected::is_configured)
    }

    pub fn shell(&self) -> &Shell {
        self.rows.shell()
    }

    pub(super) fn projects(&self) -> &[ProjectShell] {
        self.rows.projects()
    }

    /// Another one each time that the server changes a row.
    pub fn rows_revision(&self) -> Unique {
        self.rows.revision()
    }

    pub fn thread(&self, thread: &ThreadId) -> Option<&ThreadShell> {
        self.rows.thread(thread)
    }

    pub fn config(&self) -> Option<&ServerConfig> {
        self.config.get().as_ref()
    }

    pub(super) fn work_out_models(&mut self) {
        self.models.of(&self.config);
    }

    /// What its providers offer, while it is the server on screen.
    pub(super) fn models(&self) -> Option<&Models> {
        self.models.known(&self.config)
    }

    pub fn settings_revision(&self) -> Unique {
        self.settings_revision
    }

    /// The folder of its No project, on a server that starts threads without a
    /// project.
    fn no_project_folder(&self) -> Option<&str> {
        self.config()?.scratch_workspace_root.as_deref()
    }

    pub fn offers_no_project(&self) -> bool {
        self.no_project_folder().is_some()
    }

    /// Whether this server can turn a No project thread into a project
    /// (`projects.createFromThread`).
    pub fn supports_turn_into_project(&self) -> bool {
        self.config()
            .is_some_and(tern_protocol::server::ServerConfig::supports_turn_into_project)
    }

    /// Whether it forks side chats, once it said what it can.
    pub fn forks_side_chats(&self) -> Option<bool> {
        let environment = self.config()?.environment.as_ref();
        Some(environment.is_some_and(|environment| environment.capabilities.side_chats))
    }

    pub fn is_no_project(&self, project: &ProjectShell) -> bool {
        no_project::is_no_project(project, self.no_project_folder())
    }

    /// Its No project, once it has one and listed it.
    pub fn no_project(&self) -> Option<&ProjectShell> {
        let mut projects = self.shell().projects.iter();
        projects.find(|project| self.is_no_project(project))
    }

    /// Whether `thread` is one without a project, whose folder is a plain one and no
    /// worktree.
    pub fn is_without_project(&self, thread: &ThreadShell) -> bool {
        let mut projects = self.shell().projects.iter();
        projects.any(|project| project.id == thread.project_id && self.is_no_project(project))
    }

    /// Which rows may be of folders that the sidebar shows the branches of and that were not
    /// looked at for that.
    pub(super) fn unread_rows(&self) -> &Touched {
        self.rows.unread()
    }

    pub(super) fn take_unread_rows(&mut self) -> Touched {
        self.rows.take_unread()
    }

    pub(super) fn is_working(&self) -> bool {
        let mut threads = self.shell().threads.iter();
        threads.any(|thread| thread.status.is_live())
    }

    /// Whether that made the server reachable, or ended that it was.
    pub(super) fn set_link(&mut self, link: Link) -> bool {
        let was_connected = self.is_connected();
        self.workflows.link(&link);
        self.link = link;
        if !self.is_connected() {
            self.connected = None;
            // A run may start there unseen.
            self.notifier.pause();
            self.workflow_notifier.threads_sent(false);
        } else if !was_connected {
            self.connected = Some(Connected::new());
        }
        was_connected != self.is_connected()
    }

    /// Tells whether a row changed and which projects have another folder now.
    pub(super) fn take_shell(&mut self, item: ShellStreamItem, locale: Locale) -> Out {
        if matches!(item, ShellStreamItem::Synchronized) {
            self.workflow_notifier.threads_sent(true);
        }
        let of_projects = is_of_projects(&item);
        let before = if of_projects {
            self.folders()
        } else {
            Vec::new()
        };
        let changed = self.rows.apply(item);
        if of_projects {
            self.name_no_project(locale);
        }
        let moved = self.moved_since(before);
        self.terminals.follow(&moved);
        Out {
            changed,
            moved,
            ..Out::nothing()
        }
    }

    pub fn scheduled(&self) -> &ScheduledState {
        self.scheduled.get()
    }

    /// Another one each time the server says how its scheduled tasks are.
    pub(super) fn scheduled_as_of(&self) -> (ServerId, Unique) {
        (self.id, self.scheduled.revision())
    }

    pub(super) fn task_choices_as_of(&self, options: Unique) -> TaskChoicesAsOf {
        TaskChoicesAsOf {
            server: self.id,
            connected: self.is_connected(),
            config: self.config_as_of(),
            rows: self.rows_revision(),
            tasks: self.scheduled.revision(),
            options,
        }
    }

    pub(super) fn schedule(&mut self, scheduled: ScheduledState) {
        *self.scheduled.change() = scheduled;
    }

    pub(super) fn of_workflows(&self) -> &OfWorkflows {
        &self.workflows
    }

    pub(super) fn of_workflows_mut(&mut self) -> &mut OfWorkflows {
        &mut self.workflows
    }

    pub fn devices(&self) -> Option<&DeviceServiceState> {
        self.devices.as_ref().map(Kept::get)
    }

    pub(super) fn devices_as_of(&self) -> Option<Unique> {
        self.devices.as_ref().map(Kept::revision)
    }

    pub(super) fn reads_mut(&mut self) -> &mut Reads {
        &mut self.reads
    }

    pub(super) fn take_devices(&mut self, devices: DeviceServiceState) {
        self.devices = Some(Kept::new(devices));
    }

    pub(super) fn limited_runs(&self) -> &LimitedRuns {
        &self.limited_runs
    }

    /// Notes the Claude runs that a usage limit holds now, and gives those it stopped since
    /// the last time.
    pub(super) fn see_limited_runs(&mut self) -> Vec<(ThreadId, RunId)> {
        let config = self.config.get().as_ref();
        let is_claude = |thread: &_| claude_homes::is_claude(thread, config);
        self.limited_runs
            .observe(&self.rows.shell().threads, is_claude)
    }

    /// The folder of each project.
    fn folders(&self) -> Vec<(ProjectId, String)> {
        let projects = self.shell().projects.iter();
        projects
            .map(|project| (project.id.clone(), project.workspace_root.clone()))
            .collect()
    }

    /// The projects that are in another folder than in `before`. One that is gone
    /// or new did not move.
    fn moved_since(&self, before: Vec<(ProjectId, String)>) -> Vec<ProjectMoved> {
        let moved = before.into_iter().filter_map(|(project, old)| {
            let mut projects = self.shell().projects.iter();
            let new = &projects.find(|shown| shown.id == project)?.workspace_root;
            (*new != old).then(|| ProjectMoved {
                project,
                old,
                new: new.clone(),
            })
        });
        moved.collect()
    }

    /// What its threads came to since the last time. `now` and `time` are the same
    /// moment, by the window's clock and by the computer's.
    pub(super) fn news_of_threads(&mut self, now: Instant, time: Timestamp) -> News {
        let news = self.notifier.news(self.rows.shell(), time);
        if let Some(connected) = &mut self.connected {
            connected.hold(self.notifier.due(), now, time);
        }
        news
    }

    /// What of its threads was held back until `now`, though none changed.
    pub(super) fn news_held(&mut self, now: Instant, time: Timestamp) -> Option<News> {
        let time = self.connected.as_ref()?.is_due(now, time)?;
        Some(self.news_of_threads(now, time))
    }

    /// When [`Self::news_held`] has something next.
    pub(super) fn wakes(&self) -> Option<Instant> {
        self.connected.as_ref()?.wakes()
    }

    pub(super) fn observe_runs(&mut self, waiting: Option<Vec<Waiting>>) -> News {
        self.workflow_notifier.observe(waiting)
    }

    pub(super) fn observe_steps(&mut self, asks: Option<Vec<Ask>>) -> News {
        self.workflow_notifier.observe_steps(asks)
    }

    pub(super) fn observe_workers(&mut self, asks: Option<Vec<Ask>>) -> News {
        self.worker_notifier.observe(asks)
    }

    pub(super) fn take_config(&mut self, config: ServerConfig, locale: Locale) {
        self.workflows.configure(&config);
        *self.config.change() = Some(config);
        if let Some(connected) = &mut self.connected {
            connected.configure();
        }
        self.settings_revision = Unique::fresh();
        self.note_registrations();
        self.note_limits();
        // The folder that tells the project may be new.
        self.name_no_project(locale);
    }

    /// It names its providers in its config first.
    pub(super) fn take_providers(&mut self, providers: Vec<ServerProvider>) {
        if let Some(config) = self.config.change() {
            config.providers = providers;
        }
        self.note_registrations();
        self.note_limits();
    }

    fn note_registrations(&mut self) {
        let Some(config) = self.config.get() else {
            return;
        };
        let saved = &config.settings.provider_instances;
        let listed = config
            .providers
            .iter()
            .map(|provider| &provider.instance_id);
        let ids: HashSet<&String> = saved.keys().chain(listed).collect();
        self.registrations.retain(|id, _| ids.contains(id));
        for id in ids {
            let mut providers = config.providers.iter();
            let provider = providers.find(|provider| provider.instance_id == *id);
            let driver = provider.map(|provider| &provider.driver);
            let known = self.registrations.get(id);
            let is_same = known.is_some_and(|known| {
                known.settings.as_ref() == saved.get(id) && known.driver.as_ref() == driver
            });
            if !is_same {
                let registration = Registration {
                    id: Unique::fresh(),
                    settings: saved.get(id).cloned(),
                    driver: driver.cloned(),
                };
                self.registrations.insert(id.clone(), registration);
            }
        }
    }

    /// Which registration each of its provider instances is, by the instance's id.
    pub fn registrations(&self) -> impl Iterator<Item = (&String, Unique)> {
        let registrations = self.registrations.iter();
        registrations.map(|(instance, registration)| (instance, registration.id))
    }

    /// Another value whenever its config may be another.
    pub fn config_as_of(&self) -> Unique {
        self.config.revision()
    }

    pub(super) fn providers_as_of(&self) -> ProvidersAsOf {
        ProvidersAsOf {
            server: self.id,
            connection: self.connected.as_ref().map(Connected::id),
            config: self.config_as_of(),
            setup: self.provider_setup.revision(),
            checked: self.checked.revision(),
        }
    }

    pub fn provider_setup(&self) -> &HashMap<String, SetupState> {
        self.provider_setup.get()
    }

    /// The provider instances it checks for a card.
    pub fn checked(&self) -> impl Iterator<Item = &String> {
        self.checked.get().keys()
    }

    /// Whether a sign-in or an install of `instance` just succeeded. The server
    /// does not check the provider again then, as upstream's Codex setup notes.
    pub(super) fn take_setup(&mut self, instance: String, progress: Progress) -> bool {
        self.provider_setup
            .change()
            .entry(instance)
            .or_default()
            .take(progress)
    }

    /// `None` while `instance` is being checked already.
    pub(super) fn check(&mut self, instance: String) -> Option<Ticket<()>> {
        if self.checked.get().contains_key(&instance) {
            return None;
        }
        let (asked, ticket) = Asked::new();
        self.checked.change().insert(instance, asked);
        Some(ticket)
    }

    /// How the check of `instance` went, if `answer` is of the one that is under
    /// way.
    pub(super) fn end_check(
        &mut self,
        instance: &str,
        answer: Answer<()>,
    ) -> Option<Result<(), String>> {
        let result = self.checked.get().get(instance)?.open(answer)?;
        self.checked.change().remove(instance);
        Some(result)
    }

    /// Which terminals its threads have, and where each shows.
    pub fn terminals(&self) -> &Sessions {
        self.terminals.sessions()
    }

    /// The terminal at `key`, if it showed in the window.
    pub fn shown_terminal(&self, key: &TerminalKey) -> Option<TerminalId> {
        self.terminals.id(key)
    }

    /// The folder that the shell of each terminal that showed starts in.
    pub fn terminal_folders(&self) -> impl Iterator<Item = (TerminalId, &str)> {
        self.terminals.folders()
    }

    pub(super) fn shown_terminals(&self) -> &Terminals {
        &self.terminals
    }

    pub(super) fn terminals_mut(&mut self) -> &mut Terminals {
        &mut self.terminals
    }

    /// Has it send from now on what the window calls for while it is on screen, where
    /// that differs from what it was asked last: the setup of its provider instances, and
    /// the items of `thread`, that of the main conversation, and of the one `beside` it.
    ///
    /// A connection that comes back calls for none of it. The backend has it sent anew
    /// before it says that it is connected, and asking for a thread once more would cut
    /// its stream off and start another.
    pub(super) fn follow(
        &mut self,
        thread: Option<&ThreadId>,
        beside: Option<&ThreadId>,
        out: &mut Out,
    ) {
        let server = self.id;
        let instances = self.config().map_or_else(Vec::new, |config| {
            setup::set_up_by_server(&config.providers, &config.settings.provider_instances)
        });
        let Followed {
            setup,
            conversation,
            beside: aside,
        } = &mut self.followed;
        if *setup != instances {
            setup.clone_from(&instances);
            out.requests
                .push(Request::FollowSetup { server, instances });
        }
        if conversation.as_ref() != thread {
            *conversation = thread.cloned();
            let thread = conversation.clone();
            out.requests
                .push(Request::FollowConversation { server, thread });
        }
        if aside.as_ref() != beside {
            *aside = beside.cloned();
            let thread = aside.clone();
            out.requests.push(Request::FollowBeside { server, thread });
        }
    }

    pub(super) fn take_settings(&mut self, settings: ServerSettings) {
        self.settings_revision = Unique::fresh();
        if let Some(config) = self.config.change() {
            config.settings = settings;
        }
        self.note_registrations();
        self.check_access();
    }

    /// Stars or unstars a model, until the server's settings come and say.
    pub(super) fn star(&mut self, change: &FavoriteChange) {
        let FavoriteChange {
            provider,
            model,
            favorite,
        } = change;
        if let Some(config) = self.config.change() {
            let starred = config.settings.favorites.as_deref().unwrap_or_default();
            let starred = model_picker::set_favorite(starred, provider, model, *favorite);
            config.settings.favorites = Some(starred);
        }
    }

    /// Calls its No project what `locale` does.
    pub(super) fn name_no_project(&mut self, locale: Locale) {
        let config = self.config.get().as_ref();
        let folder = config.and_then(|config| config.scratch_workspace_root.as_deref());
        self.rows.name_no_project(folder, locale);
    }
}
