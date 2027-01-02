use std::collections::HashMap;

use tern_connections::form::{Form, Step};
use tern_connections::servers::{ServerKey, ServerThread};
use tern_conversation::file_saves::FileSaves;
use tern_core::panel::PanelMode;
use tern_core::panel::close_key::Press;
use tern_core::panel::owners::Owner;
use tern_core::{Instant, Kept, Unique};
use tern_devices::apart::Screens;
use tern_devices::user_devices::UserDevices;
use tern_l10n::Locale;
use tern_notifications::badge::Badge;
use tern_notifications::mutes::Mutes;
use tern_protocol::preview_automation::ReportInput;
#[cfg(test)]
use tern_providers::claude_auto_switch::Rules;
use tern_providers::claude_homes::Homes;
use tern_providers::google_accounts::SignInWatch;
use tern_providers::model_options::RememberedOptions;

use super::accounts::{AccountPrefs, ClaudeAccounts};
use super::answers_left::AnswersLeft;
use super::claude_setup::{HeldMessages, Installing};
use super::clock::{Clock, Counts};
use super::drafts::Composers;
use super::file_saves::{Finishing, Writer};
use super::files::FileNotice;
use super::leaving::Leaving;
use super::left_unsaved::LeftUnsaved;
use super::notice::Notice;
use super::pages::OverServers;
use super::panels::PanelPrefs;
use super::sending::Sending;
use super::server::ServerId;
use super::sidebar::{OfSidebar, SidebarPrefs};
use super::subagents::Subagents;

/// How the window is as it opens.
pub struct Launch {
    pub locale: Locale,
    /// Whether it is the one the user works in.
    pub active: bool,
    /// Whether the last quit left the terminal drawer open.
    pub drawer_was_open: bool,
    pub thread_panel_open: bool,
    /// How the last quit left the panels.
    pub panel: PanelPrefs,
    /// Whether edits of files are written by themselves.
    pub auto_save: bool,
    /// The options the user last chose for each model.
    pub model_options: RememberedOptions,
    /// `None` for a page in a browser, for which no server is on this computer, whatever
    /// address it has.
    pub computer: Option<Computer>,
    pub muted: Mutes,
    /// What has an alert that the user has not seen.
    pub unseen: Badge,
    pub sidebar: SidebarPrefs,
    /// Whether a device floats by itself where the user would not see it else.
    pub auto_float: bool,
}

/// What tern has on the computer that the window is on.
#[derive(Debug, Clone)]
pub struct Computer {
    /// Where Claude's homes are, without the one that the user set for the default account.
    pub claude_homes: Homes,
    pub accounts: AccountPrefs,
}

#[cfg(test)]
impl Launch {
    /// The window in front with nothing open and nothing remembered.
    pub(super) fn plain() -> Self {
        Self {
            locale: Locale::English,
            active: true,
            drawer_was_open: false,
            thread_panel_open: false,
            panel: PanelPrefs {
                hidden: tern_core::panel::ToolLayout::default(),
                mode: PanelMode::Collapsed,
            },
            auto_save: true,
            model_options: RememberedOptions::default(),
            computer: Some(Computer::plain()),
            muted: Mutes::default(),
            unseen: Badge::default(),
            sidebar: SidebarPrefs::default(),
            auto_float: true,
        }
    }
}

#[cfg(test)]
impl Computer {
    /// One that switches no account by itself.
    pub(super) fn plain() -> Self {
        Self {
            // No test may come to the homes of whoever runs it.
            claude_homes: Homes {
                home: "/nowhere".into(),
                profiles: Some("/nowhere/tern/claude-profiles".into()),
                default_home: None,
                config_dir: None,
            },
            accounts: AccountPrefs {
                rules: Rules {
                    on: false,
                    return_to_higher: false,
                },
                own_server: "ws://127.0.0.1:3773".to_owned(),
            },
        }
    }
}

/// What lasts until the window closes.
pub(super) struct ForWindow {
    /// The language the window shows, to see when the setting changes it.
    locale: Locale,
    /// Whether the window is the one the user works in, where they see for
    /// themselves what notifications would say.
    active: bool,
    clock: Clock,
    /// The connect form, which is there with no server too.
    connect_form: Form,
    /// Whether the terminal drawer was open at the last quit and none has opened
    /// since.
    restores_drawer: bool,
    /// Whether the thread panel is open, pinned beside the conversation or as a popover
    /// under the top bar's button. It stays as it is from thread to thread.
    thread_panel_open: bool,
    /// Whether the user has the thread panel show how much the thread uses, as the
    /// preferences say. It does not until the window says so.
    shows_resources: bool,
    panel_prefs: PanelPrefs,
    /// How the panel was at the last quit, if it was open, until the first thread shows.
    panel_at_launch: Option<PanelMode>,
    /// A press of the shortcut that closes the panel's tab, which waits for the key event
    /// that says whether the key repeats.
    close_tab_press: Press,
    /// The options the user last chose for each model, whichever server offers it, as the
    /// preferences keep them.
    model_options: Kept<RememberedOptions>,
    /// Whether edits of files are written by themselves, as the preferences say.
    auto_save: bool,
    /// The edits of files that are not written yet, whichever server they go to.
    file_saves: FileSaves<Writer>,
    /// The connections that the writes of removed servers still go by.
    finishing: Vec<Finishing>,
    leaving: Leaving,
    /// The files of messages that the user opened and whose bytes have not come, by the
    /// attachment. They wait on while another server is on screen.
    opening_files: HashMap<String, OpeningFile>,
    /// The last file that could not open, for a while.
    file_notice: Option<FileNotice>,
    open_picker: Option<Picker>,
    notice: Option<Notice>,
    /// The files that servers went without the last edits of.
    left_unsaved: Option<LeftUnsaved>,
    /// The Claude accounts, which all servers on this computer share.
    claude: ClaudeAccounts,
    /// The install of Claude Code under way, on the server that it began on.
    claude_install: Option<Installing>,
    held_messages: HeldMessages,
    composers: Composers,
    answers_left: AnswersLeft,
    sending: Sending,
    subagents: Subagents,
    /// Who `agy` was last signed in as on this computer.
    google_sign_in: SignInWatch,
    /// The devices that the user opened, by thread, as their tabs close otherwise than those
    /// of an agent's. They outlast the stay on their server.
    user_devices: UserDevices,
    /// What shows on the cards of the threads, whichever server they are on, and in a window
    /// of its own.
    screens: Screens<ServerThread, ServerKey>,
    /// Whether a device floats by itself, as the preferences say.
    auto_float: bool,
    /// Whether another Mac app's window is mirrored.
    mirrors_mac_app: bool,
    /// Which browser tabs a server was last told of. It outlasts the stay on that server,
    /// which has none once the window works on another.
    browsers_told: Option<(ServerId, ReportInput)>,
    pages: OverServers,
    /// The threads and the runs whose alerts the user muted, by their keys.
    muted: Kept<Mutes>,
    /// What has an alert that the user has not seen, by the same keys.
    unseen: Badge,
    sidebar: OfSidebar,
}

/// A picker that a shortcut opens and closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    Model,
    /// The runtime mode, which upstream calls permissions.
    Mode,
    /// Where a new thread works.
    Workspace,
}

/// A file of a message that opens in a panel once its bytes are there.
#[derive(Debug, PartialEq, Eq)]
pub struct OpeningFile {
    pub name: String,
    /// Whose panel it opens in, wherever the user is by then.
    pub panel: Owner,
}

impl ForWindow {
    pub(super) fn new(launch: Launch, now: Instant) -> Self {
        let Launch {
            locale,
            active,
            drawer_was_open,
            thread_panel_open,
            panel,
            auto_save,
            model_options,
            computer,
            muted,
            unseen,
            sidebar,
            auto_float,
        } = launch;
        Self {
            locale,
            active,
            clock: Clock::new(now),
            connect_form: Form::new(),
            restores_drawer: drawer_was_open,
            thread_panel_open,
            shows_resources: false,
            panel_prefs: panel,
            panel_at_launch: Some(panel.mode).filter(|mode| *mode != PanelMode::Collapsed),
            close_tab_press: Press::default(),
            model_options: Kept::new(model_options),
            auto_save,
            file_saves: FileSaves::default(),
            finishing: Vec::new(),
            leaving: Leaving::none(),
            opening_files: HashMap::new(),
            file_notice: None,
            open_picker: None,
            notice: None,
            left_unsaved: None,
            claude: ClaudeAccounts::new(computer),
            claude_install: None,
            held_messages: HeldMessages::default(),
            composers: Composers::none(),
            answers_left: AnswersLeft::none(),
            sending: Sending::none(),
            subagents: Subagents::none(),
            google_sign_in: SignInWatch::default(),
            user_devices: UserDevices::default(),
            screens: Screens::none(),
            auto_float,
            mirrors_mac_app: false,
            browsers_told: None,
            pages: OverServers::none(),
            muted: Kept::new(muted),
            unseen,
            sidebar: OfSidebar::new(sidebar),
        }
    }

    /// Ends what is over by `now`, as the window wakes.
    pub(super) fn pass(&mut self, now: Instant) {
        self.clock.pass(now);
        self.file_notice.take_if(|notice| notice.until() <= now);
    }

    pub(super) fn auto_save(&self) -> bool {
        self.auto_save
    }

    pub(super) fn set_auto_save(&mut self, on: bool) {
        self.auto_save = on;
    }

    pub(super) fn file_saves(&self) -> &FileSaves<Writer> {
        &self.file_saves
    }

    pub(super) fn file_saves_mut(&mut self) -> &mut FileSaves<Writer> {
        &mut self.file_saves
    }

    pub(super) fn leaving(&self) -> &Leaving {
        &self.leaving
    }

    pub(super) fn leaving_mut(&mut self) -> &mut Leaving {
        &mut self.leaving
    }

    pub(super) fn finishing(&self) -> &[Finishing] {
        &self.finishing
    }

    pub(super) fn finishing_mut(&mut self) -> &mut Vec<Finishing> {
        &mut self.finishing
    }

    pub(super) fn file_notice(&self) -> Option<&FileNotice> {
        self.file_notice.as_ref()
    }

    pub(super) fn notice_file(&mut self, notice: Option<FileNotice>) {
        self.file_notice = notice;
    }

    pub(super) fn speak(&mut self, locale: Locale) {
        self.locale = locale;
    }

    pub(super) fn locale(&self) -> Locale {
        self.locale
    }

    pub(super) fn activate(&mut self, active: bool) {
        self.active = active;
    }

    pub(super) fn active(&self) -> bool {
        self.active
    }

    pub(super) fn count(&mut self, counts: Counts) {
        self.clock.count(counts);
    }

    pub(super) fn step_form(&mut self, step: Step) {
        self.connect_form.take(step);
    }

    pub(super) fn connect_form(&self) -> &Form {
        &self.connect_form
    }

    pub(super) fn drawer_opened(&mut self) {
        self.restores_drawer = false;
    }

    pub(super) fn restores_drawer(&self) -> bool {
        self.restores_drawer
    }

    pub(super) fn open_thread_panel(&mut self, open: bool) {
        self.thread_panel_open = open;
    }

    pub(super) fn thread_panel_open(&self) -> bool {
        self.thread_panel_open
    }

    pub(super) fn show_resources(&mut self, show: bool) {
        self.shows_resources = show;
    }

    pub(super) fn shows_resources(&self) -> bool {
        self.shows_resources
    }

    pub(super) fn prefer_panel(&mut self, prefs: PanelPrefs) {
        self.panel_prefs = prefs;
    }

    /// Takes in how much room the panel gets that came on screen, before the preferences
    /// have it.
    pub(super) fn set_panel_mode(&mut self, mode: PanelMode) {
        self.panel_prefs.mode = mode;
    }

    pub(super) fn panel_prefs(&self) -> PanelPrefs {
        self.panel_prefs
    }

    pub(super) fn panel_at_launch(&self) -> Option<PanelMode> {
        self.panel_at_launch
    }

    /// A thread showed.
    pub(super) fn panel_launched(&mut self) {
        self.panel_at_launch = None;
    }

    pub(super) fn press_close_tab(&mut self, press: Press) {
        self.close_tab_press = press;
    }

    pub(super) fn close_tab_press(&self) -> Press {
        self.close_tab_press
    }

    pub(super) fn remember_options(&mut self, options: RememberedOptions) {
        *self.model_options.change() = options;
    }

    pub(super) fn model_options(&self) -> &RememberedOptions {
        self.model_options.get()
    }

    /// Another one each time the preferences changed.
    pub(super) fn options_as_of(&self) -> Unique {
        self.model_options.revision()
    }

    pub(super) fn open_file(&mut self, attachment: String, opening: OpeningFile) {
        self.opening_files.insert(attachment, opening);
    }

    /// Who waits for the bytes of `attachment`, which are there now.
    pub(super) fn file_came(&mut self, attachment: &str) -> Option<OpeningFile> {
        self.opening_files.remove(attachment)
    }

    pub(super) fn picker_opened(&mut self, picker: Picker) {
        self.open_picker = Some(picker);
    }

    /// Another may have opened by the time that one says it closed.
    pub(super) fn picker_closed(&mut self, picker: Picker) {
        self.open_picker.take_if(|open| *open == picker);
    }

    pub(super) fn open_picker(&self) -> Option<Picker> {
        self.open_picker
    }

    pub(super) fn say(&mut self, notice: Option<Notice>) {
        self.notice = notice;
    }

    pub(super) fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub(super) fn left_unsaved(&self) -> Option<&LeftUnsaved> {
        self.left_unsaved.as_ref()
    }

    pub(super) fn left_unsaved_mut(&mut self) -> &mut Option<LeftUnsaved> {
        &mut self.left_unsaved
    }

    pub(super) fn claude(&self) -> &ClaudeAccounts {
        &self.claude
    }

    pub(super) fn claude_mut(&mut self) -> &mut ClaudeAccounts {
        &mut self.claude
    }

    pub(super) fn claude_install(&self) -> Option<&Installing> {
        self.claude_install.as_ref()
    }

    pub(super) fn claude_install_mut(&mut self) -> &mut Option<Installing> {
        &mut self.claude_install
    }

    pub(super) fn held_messages_mut(&mut self) -> &mut HeldMessages {
        &mut self.held_messages
    }

    pub(super) fn composers(&self) -> &Composers {
        &self.composers
    }

    pub(super) fn composers_mut(&mut self) -> &mut Composers {
        &mut self.composers
    }

    pub(super) fn answers_left(&self) -> &AnswersLeft {
        &self.answers_left
    }

    pub(super) fn answers_left_mut(&mut self) -> &mut AnswersLeft {
        &mut self.answers_left
    }

    /// What holds files that no conversation on screen does.
    pub(super) fn holds_files(&mut self) -> (&mut Composers, &mut AnswersLeft) {
        (&mut self.composers, &mut self.answers_left)
    }

    pub(super) fn sending(&self) -> &Sending {
        &self.sending
    }

    pub(super) fn sending_mut(&mut self) -> &mut Sending {
        &mut self.sending
    }

    pub(super) fn subagents(&self) -> &Subagents {
        &self.subagents
    }

    pub(super) fn subagents_mut(&mut self) -> &mut Subagents {
        &mut self.subagents
    }

    pub(super) fn google_sign_in_mut(&mut self) -> &mut SignInWatch {
        &mut self.google_sign_in
    }

    pub(super) fn user_devices(&self) -> &UserDevices {
        &self.user_devices
    }

    pub(super) fn user_devices_mut(&mut self) -> &mut UserDevices {
        &mut self.user_devices
    }

    pub(super) fn screens(&self) -> &Screens<ServerThread, ServerKey> {
        &self.screens
    }

    pub(super) fn screens_mut(&mut self) -> &mut Screens<ServerThread, ServerKey> {
        &mut self.screens
    }

    pub(super) fn auto_float(&self) -> bool {
        self.auto_float
    }

    pub(super) fn set_auto_float(&mut self, on: bool) {
        self.auto_float = on;
    }

    pub(super) fn mirrors_mac_app(&self) -> bool {
        self.mirrors_mac_app
    }

    pub(super) fn mirror_mac_app(&mut self, on: bool) {
        self.mirrors_mac_app = on;
    }

    pub(super) fn browsers_told(&self) -> &Option<(ServerId, ReportInput)> {
        &self.browsers_told
    }

    pub(super) fn browsers_told_mut(&mut self) -> &mut Option<(ServerId, ReportInput)> {
        &mut self.browsers_told
    }

    /// The pages that stay open as the window goes to another server.
    pub(super) fn pages(&self) -> &OverServers {
        &self.pages
    }

    pub(super) fn sidebar(&self) -> &OfSidebar {
        &self.sidebar
    }

    pub(super) fn sidebar_mut(&mut self) -> &mut OfSidebar {
        &mut self.sidebar
    }

    pub(super) fn muted(&self) -> &Kept<Mutes> {
        &self.muted
    }

    pub(super) fn mute(&mut self, muted: Mutes) {
        *self.muted.change() = muted;
    }

    pub(super) fn unseen(&self) -> &Badge {
        &self.unseen
    }

    pub(super) fn set_unseen(&mut self, unseen: Badge) {
        self.unseen = unseen;
    }

    pub(super) fn pages_mut(&mut self) -> &mut OverServers {
        &mut self.pages
    }

    pub(super) fn clock(&self) -> &Clock {
        &self.clock
    }
}
