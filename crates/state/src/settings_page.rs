//! The settings page: the section the user chose, and what is open on the one that shows.
//! Which one that is, the search decides, which finds by the words of the page.

use tern_connections::servers::ServerProject;
use tern_core::Unique;
use tern_providers::provider_settings::AccountPage;

use super::{Out, State};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Chat,
    Sidebar,
    Files,
    Browser,
    Notifications,
    Devices,
    Power,
    Integrations,
    Backup,
    SourceControl,
    NewThreads,
    LocalServer,
    Performance,
    ScheduledTasks,
    /// Only there while the server runs workflows ([`Section::offered`]).
    Workflows,
    Providers,
    Skills,
    McpServers,
    Hooks,
    Ai,
    UsageLimits,
    Labs,
    Shortcuts,
    About,
}

impl Section {
    pub const ALL: [Section; 25] = [
        Section::Appearance,
        Section::Chat,
        Section::Sidebar,
        Section::Files,
        Section::Browser,
        Section::Notifications,
        Section::Devices,
        Section::Power,
        Section::Integrations,
        Section::Backup,
        Section::SourceControl,
        Section::NewThreads,
        Section::LocalServer,
        Section::Performance,
        Section::ScheduledTasks,
        Section::Workflows,
        Section::Providers,
        Section::Skills,
        Section::McpServers,
        Section::Hooks,
        Section::Ai,
        Section::UsageLimits,
        Section::Labs,
        Section::Shortcuts,
        Section::About,
    ];

    /// The sections that open while tern is held to its start screen for want
    /// of Node: where the Node path is, which shows first, and how tern looks
    /// and the language it speaks, which take no server.
    const WITHOUT_NODE: [Section; 2] = [Section::LocalServer, Section::Appearance];

    /// Whether the section opens, `locked` saying whether tern is held to its
    /// start screen. The list, what shows and whether the settings stay open
    /// as tern locks all go by this.
    pub fn opens(self, locked: bool) -> bool {
        !locked || Self::WITHOUT_NODE.contains(&self)
    }

    /// The section, or the first one that opens in its place.
    pub fn or_open(self, locked: bool) -> Section {
        match self.opens(locked) {
            true => self,
            false => Self::WITHOUT_NODE[0],
        }
    }

    /// The sections there are, in the list and for the search. How workflows
    /// go shows only once the server runs them, which Labs turns on.
    pub fn offered(workflows: bool) -> impl Iterator<Item = Section> {
        let sections = Self::ALL.into_iter();
        sections.filter(move |section| workflows || *section != Section::Workflows)
    }
}

/// What can be open on a section. What the user typed or chose there, the view of the section
/// has, by the [`Opened::work`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// A theme that is edited, one that is taken in from a file, or the question whether to
    /// delete one.
    Theme,
    Account(AccountPage),
    /// The shortcut that is recorded.
    Recording,
    /// The defaults of this project, in place of those of the server.
    Project(ServerProject),
}

/// What is open on the section that shows. Opened again it is another work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub work: Unique,
    pub what: What,
}

impl Opened {
    pub fn new(what: What) -> Self {
        let work = Unique::fresh();
        Self { work, what }
    }
}

pub enum SettingsChange {
    /// The user goes to this section, where this opens.
    To {
        section: Section,
        opens: Option<What>,
    },
    /// The user picks it in the list. A theme is open among the rows of the appearance, so the
    /// row of that leads to the theme itself.
    Pick(Section),
    /// This section is chosen in place of one that went. What is open stays.
    Instead(Section),
    Open(Opened),
    /// This is over, if it is still what is open.
    Close(Unique),
    /// The user types in the search, which has text then or not.
    Typed {
        text: bool,
    },
    /// The page drew this section, or none where the search finds nothing.
    Drawn(Option<Section>),
}

/// The settings while they are open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSettings {
    /// The section that the user chose. It shows while the search finds it.
    pub chosen: Section,
    /// The one that was drawn last.
    pub drawn: Option<Section>,
    /// Another thing that opens, here or on another section, takes its place.
    pub opened: Option<Opened>,
}

/// What Escape leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    Recording,
    /// The search field, which keeps its text.
    Search,
    Theme,
    Account,
    Settings,
}

impl OpenSettings {
    pub(super) fn open(locked: bool) -> Self {
        let chosen = Section::Appearance;
        let chosen = if locked {
            Section::WITHOUT_NODE[0]
        } else {
            chosen
        };
        Self {
            chosen,
            drawn: Some(chosen),
            opened: None,
        }
    }

    /// Whether it stays open as tern is held to its start screen: on a section that opens
    /// then. That one is the chosen one from then on, as nothing is searched for there.
    pub(super) fn stays_locked(&mut self) -> bool {
        let Some(drawn) = self.drawn.filter(|drawn| drawn.opens(true)) else {
            return false;
        };
        self.chosen = drawn;
        true
    }

    /// One thing at a time. `searching` says whether a search field has the keys. `theme`
    /// whether the themes still show what is open there, as a theme that changed since is not
    /// asked about any more.
    pub fn left_by_escape(&self, searching: bool, theme: bool) -> Left {
        match self.opened.as_ref().map(|opened| &opened.what) {
            Some(What::Recording) => Left::Recording,
            _ if searching => Left::Search,
            Some(What::Theme) if theme => Left::Theme,
            Some(What::Account(_)) => Left::Account,
            // The defaults of a project are left with the settings.
            Some(What::Theme | What::Project(_)) | None => Left::Settings,
        }
    }
}

impl State {
    pub(super) fn change_settings(&mut self, change: SettingsChange) -> Out {
        // What the user did last there can come as the page is closed.
        let Some(page) = self.settings_page_mut() else {
            return Out::nothing();
        };
        match change {
            SettingsChange::To { section, opens } => {
                page.chosen = section;
                page.opened = opens.map(Opened::new);
            }
            SettingsChange::Pick(section) => {
                page.chosen = section;
                let stays = |opened: &Opened| {
                    section == Section::Appearance && matches!(opened.what, What::Theme)
                };
                page.opened.take_if(|opened| !stays(opened));
            }
            SettingsChange::Instead(section) => page.chosen = section,
            SettingsChange::Open(opened) => page.opened = Some(opened),
            SettingsChange::Close(work) => {
                page.opened.take_if(|opened| opened.work == work);
            }
            SettingsChange::Typed { text } => {
                page.opened.take_if(|opened| match opened.what {
                    What::Theme | What::Account(_) => true,
                    What::Project(_) => text,
                    // The keys do not get to the search.
                    What::Recording => false,
                });
            }
            SettingsChange::Drawn(section) => page.drawn = section,
        }
        Out::nothing()
    }
}
