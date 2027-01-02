//! What the settings go by of the window: the server on screen, this computer's own, and the
//! way to change them. The window keeps one for as long as it is open, as the section that
//! backs tern up goes on once the settings close.

use gpui_kit::{App, Context, Entity, EventEmitter, Subscription, Task};
use tern_backend::Backend;
use tern_connections::servers::ServerKey;
use tern_connections_view::local::local_origin;
use tern_conversation::mcp::{Asked, NoticeState};
use tern_core::{RpcError, Unique};
use tern_protocol::ids::ProjectId;
use tern_protocol::server::{
    ServerConfig, ServerSettings, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::ProjectShell;
use tern_providers::models::ModelChoice;
use tern_scheduled::workflows::Failure;
use tern_ui::Sends;
use tokio::sync::oneshot;

use crate::state::settings_page::{OpenSettings, SettingsChange};

/// What the user changes by the settings, other than what tern keeps itself.
#[derive(Default)]
pub(crate) struct Asks {
    /// Goes to a section, and opens or closes something there.
    pub(crate) page: Sends<SettingsChange>,
    /// Changes the settings of the server on screen, which show the change once that server
    /// confirms it.
    pub(crate) update: Sends<SettingsPatch>,
    pub(crate) change: Sends<Change>,
    /// Opens the sign-in that an agent asked for.
    pub(crate) sign_in: Sends<Asked>,
}

/// A change for a row that shows it before the server confirms it, and has to know when it
/// did not.
pub(crate) struct Change {
    /// The server it is for, whichever one is on screen by then.
    pub(crate) server: ServerKey,
    pub(crate) patch: SettingsPatch,
    /// Hears once the window has the settings as they are then, or why they stayed.
    pub(crate) reply: oneshot::Sender<Result<(), Failure>>,
}

/// What is taken from the window each time that it draws.
#[derive(Default)]
pub(crate) struct Around {
    /// Whether tern is held to its start screen, where only some sections open.
    pub(crate) locked: bool,
    /// The server on screen, connected or not.
    pub(crate) server: Option<ServerKey>,
    /// Each server tern is connected to.
    pub(crate) connected: Vec<(ServerKey, Backend)>,
    /// The sign-ins that agents asked for on the server on screen, by the MCP server.
    pub(crate) sign_ins: Vec<(String, (Asked, NoticeState))>,
}

/// What the server on screen can do, and its projects. They are large, so each is taken from the
/// window only as it is another, while the settings are open.
#[derive(Default)]
pub(crate) struct Details {
    pub(crate) offers: Option<AsOf<Offers>>,
    pub(crate) projects: Option<AsOf<Vec<ProjectShell>>>,
}

pub(crate) struct Offers {
    pub(crate) config: ServerConfig,
    /// What the composer offers.
    pub(crate) models: Vec<ModelChoice>,
}

/// A value with the revision it had in the window.
pub(crate) struct AsOf<T> {
    revision: Unique,
    value: T,
}

impl<T> AsOf<T> {
    /// Has `kept` be what there is as of `revision`. It is read only where that is another.
    pub(crate) fn keep(
        kept: &mut Option<Self>,
        revision: Option<Unique>,
        read: impl FnOnce() -> Option<T>,
    ) {
        if kept.as_ref().map(|kept| kept.revision) != revision {
            *kept = revision.and_then(|revision| {
                let value = read()?;
                Some(Self { revision, value })
            });
        }
    }
}

/// The settings of the server on screen came, or went with it.
pub(crate) struct Changed;

pub(crate) struct Given {
    asks: Asks,
    /// Which section the page shows and what is open there, while there is the page.
    page: Option<OpenSettings>,
    /// Those of the server on screen. Where it is paired again they stay until it sends its
    /// own, so they are not the ones in [`Offers`].
    settings: Option<ServerSettings>,
    around: Around,
    details: Details,
}

impl EventEmitter<Changed> for Given {}

/// Whether the server with `settings` runs workflows. It does not until it sent them, and an
/// older server's never do. The ways to the page of the workflows show only while it does, but
/// for those from a run: an alert, and the thread of a step.
pub(crate) fn runs_workflows(settings: Option<&ServerSettings>) -> bool {
    settings.is_some_and(|settings| settings.workflows_enabled)
}

impl Given {
    pub(crate) fn new(asks: Asks) -> Self {
        Self {
            asks,
            page: None,
            settings: None,
            around: Around::default(),
            details: Details::default(),
        }
    }

    pub(crate) fn show_settings(
        &mut self,
        settings: Option<ServerSettings>,
        cx: &mut Context<Self>,
    ) {
        self.settings = settings;
        cx.emit(Changed);
    }

    pub(crate) fn show_page(&mut self, page: Option<OpenSettings>) {
        self.page = page;
    }

    pub(crate) fn page(&self) -> Option<&OpenSettings> {
        self.page.as_ref()
    }

    pub(crate) fn surround(&mut self, around: Around) {
        self.around = around;
    }

    pub(crate) fn details_mut(&mut self) -> &mut Details {
        &mut self.details
    }

    /// The settings of the server on screen, unknown until it sends them.
    pub(crate) fn settings(&self) -> Option<&ServerSettings> {
        self.settings.as_ref()
    }

    pub(crate) fn is_locked(&self) -> bool {
        self.around.locked
    }

    pub(crate) fn runs_workflows(&self) -> bool {
        runs_workflows(self.settings())
    }

    /// The server on screen, connected or not.
    pub(crate) fn server(&self) -> Option<&ServerKey> {
        self.around.server.as_ref()
    }

    fn connected(&self, server: &str) -> Option<&(ServerKey, Backend)> {
        let mut connected = self.around.connected.iter();
        connected.find(|(key, _)| key.origin() == server)
    }

    /// The server on screen while tern is connected to it.
    pub(crate) fn on_screen(&self) -> Option<&(ServerKey, Backend)> {
        self.connected(self.server()?.origin())
    }

    /// The same with what it offers, once it said so.
    pub(crate) fn offers(&self) -> Option<(&ServerKey, &Offers)> {
        let (server, _) = self.on_screen()?;
        Some((server, &self.details.offers.as_ref()?.value))
    }

    /// What the server on screen can do, while tern is connected to it.
    pub(crate) fn config(&self) -> Option<&ServerConfig> {
        Some(&self.offers()?.1.config)
    }

    /// A project that the server at `server` lists, while that is on screen.
    pub(crate) fn project(&self, server: &str, project: &ProjectId) -> Option<&ProjectShell> {
        let on_screen = self.server().is_some_and(|key| key.origin() == server);
        let projects = self.details.projects.as_ref().filter(|_| on_screen)?;
        let mut projects = projects.value.iter();
        projects.find(|listed| listed.id == *project)
    }

    /// The server that tern runs here, on the user's own account, while tern is connected to
    /// it, whichever one is on screen.
    pub(crate) fn this_computer(&self, cx: &App) -> Option<&Backend> {
        let (_, backend) = self.connected(&local_origin(cx))?;
        Some(backend)
    }

    /// Whether that is the one on screen, whose settings say what agents may do with the Mac
    /// app tab.
    pub(crate) fn on_this_computer(&self, cx: &App) -> bool {
        let here = local_origin(cx);
        self.server().is_some_and(|server| server.origin() == here)
    }

    /// The latest notice on the threads of the server on screen that asked `server` to sign
    /// in, and where its sign-in is.
    pub(crate) fn sign_in(&self, server: &str) -> Option<&(Asked, NoticeState)> {
        let mut asked = self.around.sign_ins.iter();
        asked.find_map(|(name, asked)| (name == server).then_some(asked))
    }

    pub(crate) fn asks(&self) -> &Asks {
        &self.asks
    }
}

/// Changes the settings of `server`, whichever server is on screen by then, and answers once
/// the window has them as they are now, or with why they stayed. Without a connection nothing
/// is sent, and nothing is later.
pub(crate) fn change(
    sends: &Sends<Change>,
    server: Option<&ServerKey>,
    patch: SettingsPatch,
    cx: &mut App,
) -> Task<Result<(), Failure>> {
    let Some(server) = server.cloned() else {
        return Task::ready(Err(Failure::Offline));
    };
    let (reply, answer) = oneshot::channel();
    let change = Change {
        server,
        patch,
        reply,
    };
    sends.send(change, cx);
    cx.spawn(async move |_| answer.await.unwrap_or(Err(Failure::Offline)))
}

/// The way of the sections that other crates draw to what the window gives.
pub(super) struct Way(pub(super) Entity<Given>);

impl Way {
    pub(super) fn given<'a>(&self, cx: &'a App) -> &'a Given {
        self.0.read(cx)
    }

    /// What names the server on screen, connected or not.
    pub(super) fn on_screen(&self, cx: &App) -> Option<String> {
        let server = self.given(cx).server()?;
        Some(server.origin().to_owned())
    }

    /// Changes the settings of `server`, whichever server is on screen by then. `None` when
    /// tern is not connected to it.
    pub(super) fn send_settings(
        &self,
        server: &str,
        patch: SettingsPatch,
        cx: &App,
    ) -> Option<oneshot::Receiver<Result<ServerSettings, RpcError>>> {
        let (_, backend) = self.given(cx).connected(server)?;
        Some(backend.call(UPDATE_SETTINGS, UpdateSettingsInput::patch(patch)))
    }

    /// The origin of the server on screen and its backend, while tern is connected to it.
    pub(super) fn backend(&self, cx: &App) -> Option<(String, Backend)> {
        let (server, backend) = self.given(cx).on_screen()?;
        Some((server.origin().to_owned(), backend.clone()))
    }

    /// Draws a section again whenever the settings of the server on screen change.
    pub(super) fn draws<T: 'static>(&self, cx: &mut Context<T>) -> Subscription {
        cx.subscribe(&self.0, |_, _, _: &Changed, cx| cx.notify())
    }
}
