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

mod clock;
mod connected;
mod failure;
mod for_window;
mod on_screen;
mod openings;
mod place;
mod server;

use std::time::Instant;

pub use clock::Counts;
pub use failure::Failure;
use for_window::ForWindow;
use jiff::Timestamp;
use on_screen::OnScreen;
pub use openings::Made;
use place::{Draft, OnThread, Place, Where};
pub use server::{Link, ProjectMoved, Server, ServerId, is_of_projects};
use tern_connections::form::{Form, Step};
use tern_connections::servers::{ServerKey, ServerProject, Servers};
use tern_core::{Answer, Ticket};
use tern_l10n::Locale;
use tern_notifications::Ask;
use tern_notifications::workflows::{News, Waiting};
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, MessageId, ProjectId, ThreadId};
use tern_protocol::server::{FavoriteChange, ServerConfig, ServerProvider, ServerSettings};
use tern_protocol::shell::{ShellStreamItem, ThreadShell};
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers::setup::Progress;
use tern_sidebar::awaited::{Awaited, Leaving, Origin};
use tern_sidebar::command::settle_thread;
use tern_sidebar::no_project::Refusal;

/// What reaches the window and changes what it knows.
pub enum Input {
    /// The language tern shows is another one now.
    Language(Locale),
    /// The person opened a tab in a specific profile. Only that thread's
    /// previous choice is superseded. Tab numbers are unique in the window.
    ProfilePicked {
        tab: u64,
        siblings: Vec<u64>,
    },
    BrowserClosed(u64),
    /// The window goes to this thread of the server on screen, or to none.
    Select(Option<ThreadId>),
    /// It goes to a thread that the lists may leave out, under this title.
    SelectUnlisted {
        thread: ThreadId,
        title: String,
    },
    /// It goes to a new thread in this project of the server on screen.
    Draft(ProjectId),
    /// This thread starts on the server on screen for the user, and opens once that
    /// lists it.
    Starting(ThreadId),
    /// The server on screen started a thread for the user.
    Launched(ThreadId),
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
    /// The user sees the thread on screen as it is now: no page covers it and they
    /// work in the window. For now the window says so, until the pages are in the
    /// state.
    Seen {
        /// What found the thread in the palette, if they opened it there just now.
        query: Option<String>,
    },
    /// A command goes to the server on screen, for what the user did there.
    CommandSent(Box<Command>, Origin),
    /// The thread on screen is among those being settled, and gives way to the
    /// next once the server settled it.
    SettlingOpen(Box<Leaving>),
    /// The server on screen took a command, or refused it.
    CommandAnswered {
        command: CommandId,
        taken: bool,
    },
    /// The user opened a page over the thread on screen.
    WentElsewhere,
    /// The window follows the server at `key`, in place of what it followed there.
    ServerFollowed {
        key: ServerKey,
        id: ServerId,
        token: String,
    },
    /// The window no longer follows the server. If it was on screen, the one after
    /// it is.
    ServerDropped(ServerKey),
    /// The window works on this server now.
    ServerShown(ServerKey),
    /// The window lets go of the server on screen.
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
    },
    Providers {
        server: ServerId,
        providers: Vec<ServerProvider>,
    },
    Settings {
        server: ServerId,
        settings: Box<ServerSettings>,
    },
    /// Usage windows of the server may have reset by then.
    ResetsPassed {
        server: ServerId,
        by: Timestamp,
    },
    /// The workflow runs of the server that need the user, or `None` while it has
    /// not said. The window reads it from the runs for as long as they are not in
    /// the state, as it does the next two.
    RunsWait {
        server: ServerId,
        waiting: Option<Vec<Waiting>>,
    },
    /// What the agents of those runs' steps ask.
    StepsAsk {
        server: ServerId,
        asks: Option<Vec<Ask>>,
    },
    /// What the workers of the server's coordinators ask.
    WorkersAsk {
        server: ServerId,
        asks: Option<Vec<Ask>>,
    },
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
    /// Something failed that no conversation says, whichever server is on screen
    /// or none.
    Failed(Failure),
    /// The user put what failed away, or goes on with something else.
    FailureGone,
    /// The window became the one the user works in, or no longer is.
    Activated(bool),
    /// Something else on screen counts the seconds now.
    Counts(Counts),
    /// The time [`Wakes`] named has come. This is what it is by the computer's
    /// clock.
    Woke(Timestamp),
}

/// What an input leads to outside the state, for the window to carry out.
pub struct Out {
    /// What servers have to tell the user, on screen or not. The window chooses
    /// how, by what is on screen before anything else follows from the input. For
    /// now: that moves here with the selection and the pages.
    pub news: Vec<(ServerKey, News)>,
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
}

impl Out {
    pub fn nothing() -> Self {
        Self {
            news: Vec::new(),
            requests: Vec::new(),
            effects: Vec::new(),
            refused: None,
            changed: false,
            moved: Vec::new(),
        }
    }

    fn of(changed: bool) -> Self {
        Self {
            changed,
            ..Self::nothing()
        }
    }

    fn tell(&mut self, server: &ServerKey, news: News) {
        if news != News::default() {
            self.news.push((server.clone(), news));
        }
    }
}

/// What has to exist outside the state. What it does not name ends.
pub struct Open {
    /// The servers the window follows, each over a connection of its own.
    pub connected: Vec<ServerId>,
}

/// Something the state asks of a server.
pub enum Request {
    /// To do this. Its answer comes over the server's channel.
    Dispatch {
        server: ServerId,
        command: Box<Command>,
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
}

/// Something the window does once.
#[derive(Debug)]
pub enum Effect {
    /// The window is on another thread, or on none. The conversation, the panel and
    /// all else that shows what is of it follow.
    Moved,
    /// The server lists the thread it started for the user, so that opens.
    ///
    /// What opens by itself, and what is left, goes back to the state as if the user
    /// had chosen it, at the place that had in the old code of the event: what comes
    /// before still sees where the window was, such as the choice of which alerts
    /// show.
    Open(ThreadId),
    /// A new thread in this project opens, as [`Input::StartWithoutProject`] asked.
    OpenDraft { project: ProjectId, carries: bool },
    /// The thread on screen is gone, so the window leaves it.
    LeaveGone,
    /// The server has no No project to start a thread without a project in.
    NoProjectRefused(Refusal),
    /// A visit that was held back is due, if the user still sees the thread.
    VisitDue,
    /// The server deleted this thread, so its side chat's tab closes.
    ThreadDeleted(ThreadId),
    /// The server settled the thread on screen, which gives way to the next one.
    /// For now: once the selection is in the state, `apply` opens it.
    OpenAfter(Box<Leaving>),
}

/// What the views draw that the window does not draw itself. A view draws again
/// when its part differs from the last one.
#[derive(Debug, PartialEq, Eq)]
pub struct Shown {
    /// For the times ago on the Workflows page: another number each half minute.
    pub half_minutes: u64,
}

/// When the state wants to look again though nothing comes in. Each time is one
/// it keeps, never one worked out from now, which would never come.
pub struct Wakes {
    clock: Instant,
    /// As a thread that waited for its work is told of.
    news: Option<Instant>,
    /// As the server may hear again that the user saw the thread on screen.
    visit: Option<Instant>,
}

impl Wakes {
    pub fn earliest(self) -> Instant {
        let Self { clock, news, visit } = self;
        news.into_iter().chain(visit).fold(clock, Instant::min)
    }
}

/// What the window knows, grouped by how long it lasts.
pub struct State {
    window: ForWindow,
    /// Every server the window follows, in the order they were added. The active
    /// one is the one it works on.
    servers: Servers<Server>,
    on_screen: OnScreen,
    selected_profiles: std::collections::HashSet<u64>,
}

impl State {
    pub fn new(locale: Locale, active: bool, now: Instant) -> Self {
        Self {
            window: ForWindow::new(locale, active, now),
            servers: Servers::default(),
            on_screen: OnScreen::new(),
            selected_profiles: Default::default(),
        }
    }

    /// Takes one input in, first ending what is over by `now`. Nothing else
    /// changes the state.
    pub fn apply(&mut self, input: Input, now: Instant) -> Out {
        self.window.pass(now);
        let mut out = self.change(input, now);
        self.compare(&mut out);
        out
    }

    /// Asks for what the state calls for now and was not asked for yet.
    fn compare(&mut self, out: &mut Out) {
        if let Some(server) = self.servers.active_mut()
            && let Some(instances) = server.follow_setup()
        {
            let server = server.id();
            out.requests
                .push(Request::FollowSetup { server, instances });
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
            Input::ProfilePicked { tab, siblings } => {
                for old in siblings {
                    self.selected_profiles.remove(&old);
                }
                self.selected_profiles.insert(tab);
            }
            Input::BrowserClosed(tab) => {
                self.selected_profiles.remove(&tab);
            }
            Input::Select(thread) => return self.select(thread),
            Input::SelectUnlisted { thread, title } => {
                let out = self.select(Some(thread));
                if let Some(on) = self.on_screen.place_mut().thread_mut() {
                    on.call(title);
                }
                return out;
            }
            Input::Draft(project) => self.on_screen.go(Place::Draft(Draft::new(project))),
            Input::Starting(thread) => {
                self.on_screen.openings_mut().await_thread(thread);
                return self.open_started();
            }
            Input::Launched(thread) => {
                let openings = self.on_screen.openings_mut();
                openings.await_thread(thread);
                // The work goes on in the new thread, so the old one is done.
                let settled = openings.end_move().map(settle_thread);
                let mut out = self.open_started();
                if let (Some(settle), Some(server)) = (settled, self.servers.active()) {
                    let (server, command) = (server.id(), Box::new(settle));
                    out.requests.push(Request::Dispatch { server, command });
                }
                return out;
            }
            Input::Moving { from, first } => self.on_screen.openings_mut().moves(from, first),
            Input::MessageRefused(message) => self.on_screen.openings_mut().refuse(&message),
            Input::StartWithoutProject { carries } => {
                return self.start_without_project(carries);
            }
            Input::NoProjectMade(answer) => {
                let mut out = Out::nothing();
                let refusal = self.on_screen.openings_mut().take_no_project(answer);
                out.effects.extend(refusal.map(Effect::NoProjectRefused));
                let at = self.on_screen.place().name();
                out.effects.extend(self.draft_due(&at));
                return out;
            }
            Input::Seen { query } => {
                let mut out = Out::nothing();
                out.requests.extend(self.see(query, now));
                return out;
            }
            Input::CommandSent(command, origin) => self.on_screen.send(*command, origin),
            Input::SettlingOpen(leaving) => self.on_screen.leave(*leaving),
            Input::CommandAnswered { command, taken } => {
                return self.on_screen.answer(&command, taken);
            }
            Input::WentElsewhere => self.on_screen.stay(),
            Input::ServerFollowed { key, id, token } => {
                self.servers.insert(key, Server::new(id, token));
            }
            Input::ServerDropped(key) => {
                self.servers.remove(&key);
            }
            Input::ServerShown(key) => {
                self.servers.activate(&key);
            }
            Input::ServerLeft => self.on_screen = OnScreen::new(),
            Input::Linked { server, link } => {
                let server = self.server_mut(server);
                return Out::of(server.is_some_and(|server| server.set_link(link)));
            }
            Input::Shell { server, item, time } => {
                let locale = self.window.locale();
                let Some((key, server)) = self.keyed_mut(server) else {
                    return Out::nothing();
                };
                let mut out = server.take_shell(item, locale);
                out.tell(&key, server.news_of_threads(now, time));
                for moved in &out.moved {
                    let project = ServerProject::new(key.clone(), moved.project.clone());
                    self.on_screen.folder_changed(&project);
                }
                if self.servers.is_active(&key) {
                    out.effects = self.follow_rows();
                }
                return out;
            }
            Input::Config { server, config } => {
                let locale = self.window.locale();
                if let Some(server) = self.server_mut(server) {
                    server.take_config(*config, locale);
                }
            }
            Input::Providers { server, providers } => {
                if let Some(server) = self.server_mut(server) {
                    server.take_providers(providers);
                }
            }
            Input::Settings { server, settings } => {
                if let Some(server) = self.server_mut(server) {
                    server.take_settings(*settings);
                }
            }
            Input::ResetsPassed { server, by } => {
                if let Some(server) = self.server_mut(server) {
                    server.pass_resets(by);
                }
            }
            Input::RunsWait { server, waiting } => {
                return self.tell(server, |server| server.news_of_runs(waiting));
            }
            Input::StepsAsk { server, asks } => {
                return self.tell(server, |server| server.news_of_steps(asks));
            }
            Input::WorkersAsk { server, asks } => {
                return self.tell(server, |server| server.news_of_workers(asks));
            }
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
                        instance: Some(instance),
                    });
                }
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
            Input::Failed(failure) => self.on_screen.fail(Some(failure)),
            Input::FailureGone => self.on_screen.fail(None),
            Input::Activated(active) => self.window.activate(active),
            Input::Counts(counts) => self.window.count(counts),
            // The second or the half minute has ended above, as it would have with
            // any input.
            Input::Woke(time) => {
                let mut out = Out::nothing();
                let servers: Vec<ServerId> = self.open().connected;
                for server in servers {
                    if let Some((key, server)) = self.keyed_mut(server)
                        && let Some(news) = server.news_held(now, time)
                    {
                        out.tell(&key, news);
                    }
                }
                let on = self.on_screen.place_mut().thread_mut();
                if on.is_some_and(|on| on.end_wait(now)) {
                    out.effects.push(Effect::VisitDue);
                }
                return out;
            }
        }
        Out::nothing()
    }

    /// Goes to `thread`, unless the window is there.
    fn select(&mut self, thread: Option<ThreadId>) -> Out {
        let mut out = Out::nothing();
        if !self.on_screen.place().is_at(thread.as_ref()) {
            let on = thread.map(|thread| Place::Thread(OnThread::new(thread)));
            self.on_screen.go(on.unwrap_or(Place::Nothing));
            out.effects.push(Effect::Moved);
        }
        out
    }

    /// Opens the thread that the server on screen started, once that lists it.
    fn open_started(&mut self) -> Out {
        let mut out = Out::nothing();
        if let Some(server) = self.servers.active() {
            let due = self.on_screen.openings_mut().thread_due(server.shell());
            out.effects.extend(due.map(Effect::Open));
        }
        out
    }

    fn start_without_project(&mut self, carries: bool) -> Out {
        let mut out = Out::nothing();
        let Some(server) = self.servers.active() else {
            return out;
        };
        if let Some(project) = server.no_project() {
            let project = project.id.clone();
            out.effects.push(Effect::OpenDraft { project, carries });
            return out;
        }
        let from = self.on_screen.place().name();
        let ticket = self.on_screen.openings_mut().ask_no_project(from, carries);
        self.on_screen.fail(None);
        let server = server.id();
        out.requests.push(Request::MakeNoProject { server, ticket });
        out
    }

    fn draft_due(&mut self, at: &Where) -> Option<Effect> {
        let server = self.servers.active()?;
        self.on_screen.openings_mut().draft_due(server.shell(), at)
    }

    /// What the rows of the server on screen have open or leave, in this order. A
    /// thread that was started opens first: a new thread that waited since before
    /// must not open over it. A thread that is not listed is gone, unless it was
    /// opened as one that the lists may leave out.
    fn follow_rows(&mut self) -> Vec<Effect> {
        let mut effects = self.open_started().effects;
        let at = match &effects[..] {
            [Effect::Open(thread)] => Where::Thread(thread.clone()),
            _ => self.on_screen.place().name(),
        };
        effects.extend(self.draft_due(&at));
        if effects.is_empty()
            && self.selected().is_some()
            && self.selected_thread().is_none()
            && self.unlisted_title().is_none()
        {
            effects.push(Effect::LeaveGone);
        }
        effects
    }

    /// Tells the server that the user sees the thread on screen, if it lists that
    /// and there is something new to tell.
    fn see(&mut self, query: Option<String>, now: Instant) -> Option<Request> {
        let server = self.servers.active()?;
        let on = self.on_screen.place_mut().thread_mut()?;
        let mut rows = server.shell().threads.iter();
        let row = rows.find(|row| &row.id == on.id())?;
        let command = Box::new(on.see(row, query, now)?);
        let server = server.id();
        Some(Request::Dispatch { server, command })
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

    fn tell(&mut self, server: ServerId, news: impl FnOnce(&mut Server) -> News) -> Out {
        let mut out = Out::nothing();
        if let Some((key, server)) = self.keyed_mut(server) {
            out.tell(&key, news(server));
        }
        out
    }

    /// Which server this one following of it is of, while it lasts.
    pub fn key_of(&self, id: ServerId) -> Option<&ServerKey> {
        let mut servers = self.servers.iter();
        servers
            .find(|(_, server)| server.id() == id)
            .map(|(key, _)| key)
    }

    pub fn servers(&self) -> &Servers<Server> {
        &self.servers
    }

    /// What has to exist now.
    pub fn open(&self) -> Open {
        let servers = self.servers.iter();
        Open {
            connected: servers.map(|(_, server)| server.id()).collect(),
        }
    }

    /// What the views are to draw now.
    pub fn shown(&self) -> Shown {
        Shown {
            half_minutes: self.window.clock().half_minutes(),
        }
    }

    /// When to look again. It takes no `now`, so that no time can depend on it.
    pub fn wakes(&self) -> Wakes {
        let working = self.servers.iter().any(|(_, server)| server.is_working());
        let news = self.servers.iter().filter_map(|(_, server)| server.wakes());
        Wakes {
            clock: self.window.clock().ends(working),
            news: news.min(),
            visit: self
                .on_screen
                .place()
                .thread()
                .and_then(OnThread::visit_due),
        }
    }

    /// The thread on screen, of the server on screen.
    pub fn selected(&self) -> Option<&ThreadId> {
        self.on_screen.place().thread().map(OnThread::id)
    }

    /// Its row, while the server lists it.
    pub fn selected_thread(&self) -> Option<&ThreadShell> {
        let selected = self.selected()?;
        let mut rows = self.servers.active()?.shell().threads.iter();
        rows.find(|row| &row.id == selected)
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
        self.on_screen.awaited()
    }

    pub fn connect_form(&self) -> &Form {
        self.window.connect_form()
    }

    /// What failed last, until the user goes on or to another server.
    pub fn failure(&self) -> Option<&Failure> {
        self.on_screen.failure()
    }

    /// Whether this live tab supplies the profile for its thread's new agent tabs.
    pub fn picked_profile(&self, tab: u64) -> bool {
        self.selected_profiles.contains(&tab)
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

    use serde_json::json;
    use tern_core::command::delete_thread;
    use tern_protocol::shell::ThreadShell;
    use tern_sidebar::command::{pin_thread, settle_thread};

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
        (State::new(Locale::English, true, now), now)
    }

    fn id(id: &str) -> ThreadId {
        ThreadId(id.into())
    }

    #[test]
    fn selecting_a_profile_only_affects_its_thread_until_the_tab_closes() {
        let (mut state, now) = state();
        for (tab, siblings) in [(1, vec![]), (2, vec![]), (3, vec![1])] {
            state.apply(Input::ProfilePicked { tab, siblings }, now);
        }
        assert!(!state.picked_profile(1));
        assert!(state.picked_profile(2));
        assert!(state.picked_profile(3));
        state.apply(Input::BrowserClosed(3), now);
        assert!(!state.picked_profile(1));
        assert!(!state.picked_profile(3));
        assert!(state.picked_profile(2));
    }

    #[test]
    fn the_window_keeps_its_language_until_another_is_chosen() {
        let now = Instant::now();
        let mut state = State::new(Locale::Korean, true, now);
        assert_eq!(state.locale(), Locale::Korean);
        state.apply(Input::Language(Locale::English), now);
        assert_eq!(state.locale(), Locale::English);
    }

    #[test]
    fn the_window_is_active_as_it_was_last_told() {
        let now = Instant::now();
        let mut state = State::new(Locale::English, false, now);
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
            // What begins to count within a second is drawn at its end, as all is.
            state.apply(Input::Counts(counts), began + second * 4 + HALF_SECOND);
            for seconds in 5..8 {
                let end = began + second * seconds;
                assert_eq!(state.wakes().earliest(), end, "{counts:?}");
                state.apply(Input::Woke(TIME), end);
            }
            state.apply(Input::Counts(NOTHING), began + second * 8);
            assert_eq!(state.wakes().earliest(), began + second * 30, "{counts:?}");
        }
    }

    #[test]
    fn the_clock_goes_on_while_other_inputs_come_each_half_second() {
        let (mut state, began) = state();
        let [limits, _] = EACH;
        state.apply(Input::Counts(limits), began);
        let mut ends = Vec::new();
        for half_seconds in 1..=60 {
            let end = state.wakes().earliest();
            if ends.last() != Some(&end) {
                ends.push(end);
            }
            state.apply(Input::WentElsewhere, began + HALF_SECOND * half_seconds);
        }
        let seconds = (1..=30).map(|second| began + Duration::from_secs(second));
        assert_eq!(ends, seconds.collect::<Vec<_>>());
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

    /// A state in which the threads `a`, on screen, and `b` are being settled
    /// from the sidebar, with the commands that do so.
    fn settling() -> (State, Instant, [CommandId; 2]) {
        let (mut state, now) = state();
        let commands = ["a", "b"].map(|thread| {
            let settle = settle_thread(id(thread));
            let command = settle.id().clone();
            state.apply(Input::CommandSent(Box::new(settle), Origin::Sidebar), now);
            command
        });
        let open: ThreadShell = serde_json::from_value(json!({
            "id": "a", "projectId": "project", "title": "a",
            "modelSelection": { "instanceId": "codex", "model": "fake-model" },
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": { "relationshipToParent": null }, "status": "idle",
            "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
        }))
        .unwrap();
        let [first, second] = commands.clone();
        let settles = vec![(first, id("a")), (second, id("b"))];
        let leaving = Leaving::new(&open, settles).unwrap();
        state.apply(Input::SettlingOpen(Box::new(leaving)), now);
        (state, now, commands)
    }

    fn answer(state: &mut State, command: &CommandId, taken: bool, now: Instant) -> Out {
        let command = command.clone();
        state.apply(Input::CommandAnswered { command, taken }, now)
    }

    #[test]
    fn the_next_thread_opens_with_the_answer_that_settled_the_one_on_screen() {
        let (mut state, now, [open, other]) = settling();
        assert!(answer(&mut state, &other, true, now).effects.is_empty());
        let out = answer(&mut state, &open, true, now);
        assert!(matches!(out.effects[..], [Effect::OpenAfter(_)]));
        assert_eq!(out.refused, None);
        // The same answer again finds nothing that waits.
        assert!(answer(&mut state, &open, true, now).effects.is_empty());
    }

    #[test]
    fn a_refusal_says_where_the_user_acted_and_opens_nothing() {
        let (mut state, now, [open, _]) = settling();
        let pin = pin_thread(id("a"), None);
        let pinned = pin.id().clone();
        let sent = Input::CommandSent(Box::new(pin), Origin::Conversation);
        state.apply(sent, now);
        for (command, origin) in [(open, Origin::Sidebar), (pinned, Origin::Conversation)] {
            let out = answer(&mut state, &command, false, now);
            assert!(out.effects.is_empty());
            assert_eq!(out.refused, Some(origin));
        }
    }

    #[test]
    fn an_answer_opens_nothing_once_the_user_or_the_window_went_elsewhere() {
        for taken in [true, false] {
            let (mut state, now, [open, _]) = settling();
            state.apply(Input::WentElsewhere, now);
            let out = answer(&mut state, &open, taken, now);
            assert!(out.effects.is_empty());
            // It still shows where the user settled it.
            assert_eq!(out.refused, (!taken).then_some(Origin::Sidebar));

            let (mut state, now, [open, _]) = settling();
            state.apply(Input::ServerLeft, now);
            let out = answer(&mut state, &open, taken, now);
            assert!(out.effects.is_empty());
            assert_eq!(out.refused, None);
        }
    }

    #[test]
    fn a_failure_stays_until_the_user_goes_on_or_to_another_server() {
        let failure = |reason: &str| Input::Failed(reason.into());
        for ends in [Input::FailureGone, Input::ServerLeft] {
            // There is no server yet.
            let (mut state, now) = state();
            state.apply(failure("one"), now);
            state.apply(failure("two"), now);
            state.apply(Input::WentElsewhere, now);
            state.apply(Input::Activated(false), now);
            assert_eq!(state.failure(), Some(&"two".into()));
            state.apply(ends, now);
            assert_eq!(state.failure(), None);
        }
    }

    #[test]
    fn a_deleted_thread_is_named_once_the_server_deleted_it() {
        for taken in [true, false] {
            let (mut state, now) = state();
            let delete = delete_thread(id("side"));
            let command = delete.id().clone();
            let sent = Input::CommandSent(Box::new(delete), Origin::Conversation);
            state.apply(sent, now);
            let deleted: Vec<_> = answer(&mut state, &command, taken, now)
                .effects
                .into_iter()
                .map(|effect| match effect {
                    Effect::ThreadDeleted(thread) => thread,
                    other @ (Effect::Open(_)
                    | Effect::OpenDraft { .. }
                    | Effect::LeaveGone
                    | Effect::NoProjectRefused(_)
                    | Effect::Moved
                    | Effect::VisitDue
                    | Effect::OpenAfter(_)) => {
                        panic!("{other:?}")
                    }
                })
                .collect();
            let expected = if taken { vec![id("side")] } else { vec![] };
            assert_eq!(deleted, expected);
        }
    }
}
