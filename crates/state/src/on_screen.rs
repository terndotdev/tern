use tern_connections::servers::ServerProject;
use tern_core::panel::owners::Panels;
use tern_core::{Instant, Shell};
use tern_devices::DeviceKey;
use tern_protocol::command::Command;
use tern_protocol::ids::CommandId;
use tern_sidebar::awaited::Origin;

use super::Failure;
use super::actions::Actions;
use super::beside::Beside;
use super::docker::DockerId;
use super::files::FilesAsked;
use super::git::{NewThread, Running, Stashes};
use super::on_link::OnLink;
use super::openings::Openings;
use super::pages::OfServer;
use super::panels::Panel;
use super::place::{OnThread, Place, PlaceId};
use super::side_chats::SideChatsBeside;
use super::sidebar::PickedAndFound;
use super::talk::{Keeps, Talks};

/// What lasts until the window works on another server.
pub(super) struct OnScreen {
    place: Place,
    stay: PlaceId,
    /// Where the user saw a thread as the last update of the window ended.
    seen_at: Option<PlaceId>,
    openings: Openings,
    actions: Actions,
    /// What failed last. It is here also when it is no server's, as when a file
    /// was not saved: going to another server puts either away.
    failure: Option<Failure>,
    /// Whether it is checking its providers, for the notice above a composer.
    checks_providers: bool,
    git: Running,
    stashes: Stashes,
    new_thread: NewThread,
    panels: Panels<Panel>,
    beside: Beside,
    talks: Talks,
    side_chats: SideChatsBeside,
    files: FilesAsked,
    /// The devices of the thread on screen that something draws, in the order they came.
    /// Only [`State::follow_devices`](super::State::follow_devices) changes them.
    devices: Vec<DeviceKey>,
    /// `Some` while a panel has the Docker tab.
    docker: Option<DockerId>,
    /// The page that has the conversation's place, if that is of the server.
    page: Option<OfServer>,
    sidebar: PickedAndFound,
    /// `Some` while the connection to it is up.
    on_link: Option<OnLink>,
}

impl OnScreen {
    pub(super) fn new() -> Self {
        Self {
            place: Place::Nothing,
            stay: PlaceId::fresh(),
            seen_at: None,
            openings: Openings::none(),
            actions: Actions::none(),
            failure: None,
            checks_providers: false,
            git: Running::none(),
            stashes: Stashes::none(),
            new_thread: NewThread::new(),
            panels: Panels::new(),
            beside: Beside::Nothing,
            talks: Talks::none(),
            side_chats: SideChatsBeside::none(),
            files: FilesAsked::none(),
            devices: Vec::new(),
            docker: None,
            page: None,
            sidebar: PickedAndFound::none(),
            on_link: None,
        }
    }

    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    pub(super) fn place_mut(&mut self) -> &mut Place {
        &mut self.place
    }

    pub(super) fn openings(&self) -> &Openings {
        &self.openings
    }

    pub(super) fn openings_mut(&mut self) -> &mut Openings {
        &mut self.openings
    }

    pub(super) fn stay(&self) -> PlaceId {
        self.stay
    }

    pub(super) fn seen_at(&self) -> Option<PlaceId> {
        self.seen_at
    }

    pub(super) fn see_at(&mut self, at: Option<PlaceId>) {
        self.seen_at = at;
    }

    /// Goes to `place`, where the user stays: what would have opened after the
    /// thread they left does not. Another new thread has nothing of the one before.
    pub(super) fn go(&mut self, place: Place, keeps: Keeps<'_>) {
        self.actions.stay();
        if place.draft().is_some() {
            self.new_thread = NewThread::new();
        }
        self.talks.go(&place, keeps);
        self.place = place;
        self.stay = PlaceId::fresh();
    }

    pub(super) fn actions(&self) -> &Actions {
        &self.actions
    }

    pub(super) fn actions_mut(&mut self) -> &mut Actions {
        &mut self.actions
    }

    /// Notes `command` as [`Actions::send`] does.
    pub(super) fn send(
        &mut self,
        command: Command,
        origin: Origin,
        shell: &Shell,
        now: Instant,
    ) -> (CommandId, Option<Command>) {
        let selected = self.place.thread().map(OnThread::id);
        self.actions.send(command, origin, shell, selected, now)
    }

    pub(super) fn fail(&mut self, failure: Option<Failure>) {
        self.failure = failure;
    }

    /// Puts away that the folder of `project` is not there, once it has another.
    pub(super) fn folder_changed(&mut self, project: &ServerProject) {
        self.failure
            .take_if(|failure| failure.without_folder.as_ref() == Some(project));
    }

    pub(super) fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub(super) fn check_providers(&mut self, on: bool) {
        self.checks_providers = on;
    }

    pub(super) fn checks_providers(&self) -> bool {
        self.checks_providers
    }

    pub(super) fn git(&self) -> &Running {
        &self.git
    }

    pub(super) fn git_mut(&mut self) -> &mut Running {
        &mut self.git
    }

    pub(super) fn stashes(&self) -> &Stashes {
        &self.stashes
    }

    pub(super) fn stashes_mut(&mut self) -> &mut Stashes {
        &mut self.stashes
    }

    pub(super) fn new_thread(&self) -> &NewThread {
        &self.new_thread
    }

    pub(super) fn new_thread_mut(&mut self) -> &mut NewThread {
        &mut self.new_thread
    }

    pub(super) fn panels(&self) -> &Panels<Panel> {
        &self.panels
    }

    pub(super) fn panels_mut(&mut self) -> &mut Panels<Panel> {
        &mut self.panels
    }

    pub(super) fn beside(&self) -> &Beside {
        &self.beside
    }

    pub(super) fn show_beside(&mut self, shows: Beside, keeps: Keeps<'_>) {
        self.talks.show_beside(&shows, keeps);
        self.beside = shows;
    }

    pub(super) fn talks(&self) -> &Talks {
        &self.talks
    }

    pub(super) fn talks_mut(&mut self) -> &mut Talks {
        &mut self.talks
    }

    pub(super) fn side_chats(&self) -> &SideChatsBeside {
        &self.side_chats
    }

    pub(super) fn side_chats_mut(&mut self) -> &mut SideChatsBeside {
        &mut self.side_chats
    }

    pub(super) fn files(&self) -> &FilesAsked {
        &self.files
    }

    pub(super) fn files_mut(&mut self) -> &mut FilesAsked {
        &mut self.files
    }

    pub(super) fn devices(&self) -> &[DeviceKey] {
        &self.devices
    }

    pub(super) fn devices_mut(&mut self) -> &mut Vec<DeviceKey> {
        &mut self.devices
    }

    pub(super) fn docker(&self) -> Option<DockerId> {
        self.docker
    }

    pub(super) fn docker_mut(&mut self) -> &mut Option<DockerId> {
        &mut self.docker
    }

    pub(super) fn page(&self) -> Option<&OfServer> {
        self.page.as_ref()
    }

    pub(super) fn page_mut(&mut self) -> &mut Option<OfServer> {
        &mut self.page
    }

    pub(super) fn sidebar(&self) -> &PickedAndFound {
        &self.sidebar
    }

    pub(super) fn sidebar_mut(&mut self) -> &mut PickedAndFound {
        &mut self.sidebar
    }

    pub(super) fn link(&mut self, on_link: Option<OnLink>) {
        self.on_link = on_link;
    }

    pub(super) fn on_link(&self) -> Option<&OnLink> {
        self.on_link.as_ref()
    }

    pub(super) fn on_link_mut(&mut self) -> Option<&mut OnLink> {
        self.on_link.as_mut()
    }
}
