//! The settings, as a page in place of the workspace, as Orca shows them: a
//! column of sections with a search on the left, and the chosen section's
//! settings on the right.
//!
//! Every control reads the setting as it is now and writes it through the
//! same calls the menu items use, so the page and the menus stay in step
//! whichever one the user changes.

mod custom_hooks;
mod custom_skills;
pub(crate) mod given;
mod limits;
mod mcp_servers;
pub(crate) mod new_thread_defaults;
mod power;
mod search;
mod shortcuts;
mod source_control;
mod themes;
mod workflows;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_connections::servers::ServerProject;
use tern_protocol::server::SettingsPatch;

use crate::l10n::{Strings, t};
use crate::prefs::{self, Appearance, Language, Prefs, TextSize};
use crate::workspace;
use given::Given;
use limits::ServerItem;
use search::Searchable;
use tern_backup_view::{BackupView, t as backup_text};
use tern_composer_view::settings::{self as composer_settings, Item as ComposerItem};
use tern_connections_view::node_setting::NodeSetting;
use tern_conversation_view::settings::{self as conversation_settings, Item as ConversationItem};
use tern_devices_view::settings::{self as device_settings, Item as DeviceItem, MacAppAgents};
use tern_devices_view::text::t as devices_text;
use tern_devices_view::xcode::XcodeSetting;
use tern_docker_view::cli_setting::DockerCliSetting;
use tern_docker_view::text::t as docker_text;
use tern_git_view::cli_setting::GitCliSetting;
use tern_git_view::github_star::{self, StarCard};
use tern_git_view::text::t as git_text;
use tern_notifications_view::notify::{DesktopDelivery, NotificationPermission};
use tern_notifications_view::settings::Item as NotificationsItem;
use tern_notifications_view::text::t as notifications_text;
use tern_providers_view::content::{Changed, Content};
use tern_providers_view::limit_settings::{self, Item as LimitItem};
use tern_providers_view::minutes_setting::Item as Minutes;
use tern_providers_view::provider_settings::{AccountPageChanged, ProvidersView};
use tern_providers_view::text::t as providers_text;
use tern_scheduled_view::content::Content as Tasks;
use tern_scheduled_view::scheduled_tasks::ScheduledTasksView;
use tern_scheduled_view::text::t as scheduled_text;
use tern_scheduled_view::workflows::setting::{self as workflows_setting, WorkflowItem};
use tern_sidebar_view::settings::Item as SidebarItem;
use tern_sidebar_view::text::t as sidebar_text;
use tern_thread_panel_view::performance::PerformanceView;
use tern_thread_panel_view::text::t as thread_panel_text;
use tern_ui::look::{self, Lucide, choices};
use tern_updater_view::updater;

/// The page's key context, where Esc goes back to the app.
pub const CONTEXT: &str = "Settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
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

/// One setting, or one row of the shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Theme,
    CustomThemes,
    Language,
    TextSize,
    /// The settings of the conversation and the files beside it, which
    /// `tern-conversation-view` draws.
    Conversation(ConversationItem),
    /// The composer's settings, which `tern-composer-view` draws.
    Composer(ComposerItem),
    /// The Sidebar section's settings, which `tern-sidebar-view` draws.
    Sidebar(SidebarItem),
    /// Which project the Pull Requests and Issues pages open on, which
    /// `tern-listings-view` draws, at the top of Source Control.
    ListingsOpenOn,
    /// Where web links open, where the panel has a browser tab, which
    /// `tern-preview-view` draws.
    OpenLinks,
    /// When a browser tab that does not show is unloaded.
    UnloadTabs,
    BrowserData,
    /// The Notifications section's settings, which
    /// `tern-notifications-view` draws.
    Notifications(NotificationsItem),
    /// The device settings, which `tern-devices-view` draws.
    Devices(DeviceItem),
    /// The Usage limits section's settings, which `tern-providers-view`
    /// draws.
    Limits(LimitItem),
    /// Whether the server runs workflows, in Labs, and how many agents they
    /// have at work at once and what they do without a person, in their own
    /// section. `tern-scheduled-view` draws them.
    Workflows(WorkflowItem),
    /// What the server goes by that the user can set ([`limits`]).
    Server(ServerItem),
    /// The Git CLI path, which `tern-git-view` draws.
    GitCli,
    PreventSleep,
    /// The Docker CLI path, which `tern-docker-view` draws.
    DockerCli,
    /// Exporting and importing a backup file, which the section draws itself.
    Backup,
    SourceControl,
    NewThreads,
    /// The Node path, which `tern-connections-view` draws.
    NodePath,
    /// The scheduled tasks, which the section draws itself.
    ScheduledTasks,
    /// The provider cards, which the section draws itself.
    Providers,
    /// The skills written in tern, which the section draws itself.
    Skills,
    /// The MCP servers, which the section draws itself.
    McpServers,
    /// The hooks written in tern, which the section draws itself.
    Hooks,
    /// Claude Code's card draws these too.
    AutoSwitchClaude,
    ClaudeReturnToHigher,
    ClaudeAccounts,
    /// The command at this index of [`crate::keymap::SHORTCUTS`].
    Shortcut(usize),
    /// tern's version and its update button, which `tern-updater-view`
    /// draws.
    Version,
}

impl Section {
    const ALL: [Section; 25] = [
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
    fn opens(self, locked: bool) -> bool {
        !locked || Self::WITHOUT_NODE.contains(&self)
    }

    /// The section, or the first one that opens in its place.
    fn or_open(self, locked: bool) -> Section {
        match self.opens(locked) {
            true => self,
            false => Self::WITHOUT_NODE[0],
        }
    }

    /// The sections there are, in the list and for the search. How workflows
    /// go shows only once the server runs them, which Labs turns on.
    fn offered(workflows: bool) -> impl Iterator<Item = Section> {
        let sections = Self::ALL.into_iter();
        sections.filter(move |section| workflows || *section != Section::Workflows)
    }

    fn title(self, cx: &App) -> &'static str {
        let t = t(cx);
        match self {
            Section::Appearance => t.section_appearance,
            Section::Chat => t.section_chat,
            Section::Sidebar => sidebar_text(cx).section_sidebar,
            Section::Files => t.section_files,
            Section::Browser => tern_preview_view::text::t(cx).browser,
            Section::Notifications => notifications_text(cx).section_notifications,
            Section::Devices => devices_text(cx).section_devices,
            Section::Power => t.section_power,
            Section::Integrations => t.section_integrations,
            Section::Backup => backup_text(cx).title,
            Section::SourceControl => source_control::text(cx).title,
            Section::NewThreads => new_thread_defaults::text(cx).title,
            Section::LocalServer => t.section_local_server,
            Section::Performance => thread_panel_text(cx).section_performance,
            Section::ScheduledTasks => scheduled_text(cx).section,
            Section::Workflows => workflows_setting::section(cx)[0],
            Section::Providers => providers_text(cx).providers.section,
            Section::Skills => custom_skills::text(cx).title,
            Section::McpServers => mcp_servers::text(cx).title,
            Section::Hooks => custom_hooks::text(cx).title,
            Section::Ai => t.section_ai,
            Section::UsageLimits => providers_text(cx).limits.section,
            Section::Labs => t.section_labs,
            Section::Shortcuts => t.section_shortcuts,
            Section::About => tern_updater_view::text::t(cx).section,
        }
    }

    /// The icon beside the section in the list, as Orca's.
    fn icon(self) -> Lucide {
        match self {
            Section::Appearance => Lucide::SunMoon,
            Section::Chat => Lucide::MessagesSquare,
            Section::Sidebar => Lucide::PanelLeft,
            Section::Files => Lucide::Folder,
            Section::Browser => Lucide::Globe,
            Section::Notifications => Lucide::Bell,
            Section::Devices => Lucide::Smartphone,
            Section::Power => Lucide::Plug,
            Section::Integrations => Lucide::Container,
            Section::Backup => Lucide::ArchiveRestore,
            Section::SourceControl => Lucide::GitBranch,
            Section::NewThreads => Lucide::SquarePen,
            Section::LocalServer => Lucide::Server,
            Section::Performance => Lucide::Gauge,
            Section::ScheduledTasks => Lucide::CalendarClock,
            Section::Workflows => Lucide::Workflow,
            Section::Providers => Lucide::Bot,
            Section::Skills => Lucide::BookOpen,
            Section::McpServers => Lucide::Plug,
            Section::Hooks => Lucide::Zap,
            Section::Ai => Lucide::Sparkles,
            Section::UsageLimits => Lucide::Gauge,
            Section::Labs => Lucide::FlaskConical,
            Section::Shortcuts => Lucide::Keyboard,
            Section::About => Lucide::Info,
        }
    }

    fn help(self, cx: &App) -> &'static str {
        let t = t(cx);
        match self {
            Section::Appearance => t.section_appearance_help,
            Section::Chat => t.section_chat_help,
            Section::Sidebar => sidebar_text(cx).section_sidebar_help,
            Section::Files => t.section_files_help,
            Section::Browser => tern_preview_view::text::t(cx).profile_help,
            Section::Notifications => notifications_text(cx).section_notifications_help,
            Section::Devices => devices_text(cx).section_devices_help,
            Section::Power => t.section_power_help,
            Section::Integrations => t.section_integrations_help,
            Section::Backup => backup_text(cx).help,
            Section::SourceControl => t.section_source_control_help,
            Section::NewThreads => new_thread_defaults::text(cx).help,
            Section::LocalServer => t.section_local_server_help,
            Section::Performance => thread_panel_text(cx).section_performance_help,
            Section::ScheduledTasks => scheduled_text(cx).section_help,
            Section::Workflows => workflows_setting::section(cx)[1],
            Section::Providers => providers_text(cx).providers.section_help,
            Section::Skills => custom_skills::text(cx).help,
            Section::McpServers => mcp_servers::text(cx).help,
            Section::Hooks => custom_hooks::text(cx).help,
            Section::Ai => t.section_ai_help,
            Section::UsageLimits => providers_text(cx).limits.section_help,
            Section::Labs => t.section_labs_help,
            Section::Shortcuts => t.section_shortcuts_help,
            Section::About => tern_updater_view::text::t(cx).section_help,
        }
    }

    /// Whether the section's view draws its heading, as one whose add button
    /// stands beside the help does.
    fn heads_itself(self) -> bool {
        matches!(
            self,
            Section::Providers | Section::Skills | Section::McpServers | Section::Hooks
        )
    }

    fn items(self) -> Vec<Item> {
        match self {
            // The custom themes come last, so the editor opening among
            // them leaves the rows above where they are.
            Section::Appearance => vec![
                Item::Theme,
                Item::Language,
                Item::Conversation(ConversationItem::ChatWidth),
                Item::Conversation(ConversationItem::MessageRail),
                Item::TextSize,
                Item::CustomThemes,
            ],
            Section::Chat => vec![
                Item::Composer(ComposerItem::ContinueMarkdownLists),
                Item::Conversation(ConversationItem::ChatDiagrams),
            ],
            // The server's comes before those that place a card's items.
            Section::Sidebar => {
                let mut items: Vec<Item> = SidebarItem::all().map(Item::Sidebar).collect();
                let cards = items
                    .iter()
                    .position(|item| matches!(item, Item::Sidebar(SidebarItem::Row(_))))
                    .unwrap_or(items.len());
                items.insert(cards, Item::Server(ServerItem::SettleAfter));
                items
            }
            // Only a platform with a browser tab has one to unload.
            Section::Browser if tern_preview_view::host::SUPPORTED => {
                vec![Item::UnloadTabs, Item::BrowserData]
            }
            Section::Browser => vec![Item::BrowserData],
            Section::Files => {
                let mut items = vec![
                    Item::Conversation(ConversationItem::OpenFiles),
                    Item::Conversation(ConversationItem::OpenHtmlFiles),
                ];
                // Only a platform with a browser tab has a choice to make.
                if tern_preview_view::host::SUPPORTED {
                    items.push(Item::OpenLinks);
                }
                items.push(Item::Conversation(ConversationItem::AutoSave));
                items.push(Item::Conversation(ConversationItem::Minimap));
                items
            }
            Section::Notifications => NotificationsItem::ALL.map(Item::Notifications).to_vec(),
            Section::Devices => DeviceItem::in_section()
                .into_iter()
                .map(Item::Devices)
                .collect(),
            Section::Power => vec![Item::PreventSleep],
            Section::Integrations => vec![Item::GitCli, Item::DockerCli],
            Section::Backup => vec![Item::Backup],
            // The app's own row over the server's settings, so it shows
            // without a server too.
            Section::SourceControl => vec![
                Item::ListingsOpenOn,
                Item::Server(ServerItem::FetchRemotes),
                Item::Server(ServerItem::WatchComments),
                Item::SourceControl,
            ],
            Section::NewThreads => vec![Item::NewThreads],
            Section::LocalServer => vec![Item::NodePath],
            Section::Performance => vec![
                Item::Server(ServerItem::Agents(Minutes::StopIdle)),
                Item::Server(ServerItem::TerminalLines),
            ],
            Section::ScheduledTasks => vec![Item::ScheduledTasks],
            Section::Workflows => WorkflowItem::SECTION.map(Item::Workflows).to_vec(),
            Section::Providers => vec![
                Item::Providers,
                Item::ClaudeAccounts,
                Item::AutoSwitchClaude,
                Item::ClaudeReturnToHigher,
                // The pages of Claude Code and of Antigravity draw theirs.
                Item::Server(ServerItem::Agents(Minutes::StopFailingClaude)),
                Item::Server(ServerItem::Agents(Minutes::StopSilentAntigravity)),
                Item::Server(ServerItem::Agents(Minutes::CheckAgents)),
            ],
            Section::Skills => vec![Item::Skills],
            Section::McpServers => vec![Item::McpServers],
            Section::Hooks => vec![Item::Hooks],
            Section::Ai => {
                let mut items = vec![
                    Item::Composer(ComposerItem::Suggestions),
                    Item::Composer(ComposerItem::SkillsInSlashMenu),
                    Item::Composer(ComposerItem::FollowUp),
                    Item::Server(ServerItem::Agents(Minutes::SayNoResponse)),
                ];
                if cfg!(target_os = "macos") {
                    items.push(Item::Devices(DeviceItem::MacAppAgents));
                }
                items
            }
            Section::UsageLimits => LimitItem::ALL.map(Item::Limits).to_vec(),
            Section::Labs => vec![Item::Workflows(WorkflowItem::Enabled)],
            Section::Shortcuts => (0..crate::keymap::SHORTCUTS.len())
                .map(Item::Shortcut)
                .collect(),
            Section::About => vec![Item::Version],
        }
    }
}

/// The sections under their headings, as the list shows them.
fn groups(t: &Strings) -> [(&'static str, &'static [Section]); 3] {
    [
        (
            t.group_general,
            &[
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
            ],
        ),
        (
            t.group_server,
            &[
                Section::LocalServer,
                Section::Performance,
                Section::NewThreads,
                Section::SourceControl,
                Section::ScheduledTasks,
                Section::Workflows,
                Section::Providers,
                Section::Skills,
                Section::McpServers,
                Section::Hooks,
                Section::Ai,
                Section::UsageLimits,
                Section::Labs,
            ],
        ),
        (t.group_help, &[Section::Shortcuts, Section::About]),
    ]
}

/// The `sections` with the texts the settings search finds each and its items
/// by.
fn searchable<'a>(
    sections: impl IntoIterator<Item = Section>,
    section_texts: impl Fn(Section) -> [&'a str; 2],
    item_texts: impl Fn(Item) -> Vec<&'a str>,
) -> Vec<Searchable<'a, Section, Item>> {
    sections
        .into_iter()
        .map(|section| Searchable {
            section,
            texts: section_texts(section).to_vec(),
            items: section
                .items()
                .into_iter()
                .map(|item| (item, item_texts(item)))
                .collect(),
        })
        .collect()
}

/// A label, what the setting does, and words it is also found by.
fn item_texts(item: Item, cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    match item {
        Item::Theme => [
            t.setting_theme,
            t.setting_theme_help,
            t.setting_theme_keywords,
        ],
        Item::CustomThemes => {
            let themes = themes::text(cx);
            [themes.title, themes.help, themes.keywords]
        }
        Item::Language => [
            t.setting_language,
            t.setting_language_help,
            t.setting_language_keywords,
        ],
        Item::TextSize => [
            t.setting_text_size,
            t.setting_text_size_help,
            t.setting_text_size_keywords,
        ],
        Item::Sidebar(item) => item.texts(cx),
        Item::ListingsOpenOn => tern_listings_view::settings::texts(cx),
        Item::Conversation(item) => item.texts(cx),
        Item::Composer(item) => item.texts(cx),
        Item::OpenLinks => tern_preview_view::settings::texts(cx),
        Item::UnloadTabs => tern_preview_view::settings::unload_texts(cx),
        Item::BrowserData => tern_preview_view::settings::data_texts(cx),
        Item::Notifications(item) => item.texts(cx),
        Item::Devices(item) => item.texts(cx),
        Item::Limits(item) => item.texts(cx),
        Item::Workflows(item) => item.texts(cx),
        Item::Server(item) => item.texts(cx),
        Item::PreventSleep => [
            t.setting_sleep,
            t.setting_sleep_help,
            t.setting_sleep_keywords,
        ],
        Item::GitCli => [
            git_text(cx).setting_git_cli,
            git_text(cx).setting_git_cli_help,
            git_text(cx).setting_git_cli_keywords,
        ],
        Item::DockerCli => [
            docker_text(cx).setting_docker_cli,
            docker_text(cx).setting_docker_cli_help,
            docker_text(cx).setting_docker_cli_keywords,
        ],
        Item::Backup => {
            let t = backup_text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::NodePath => {
            let t = tern_connections_view::text::t(cx);
            [t.setting_node, t.setting_node_help, t.setting_node_keywords]
        }
        Item::SourceControl => {
            let t = source_control::text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::NewThreads => {
            let t = new_thread_defaults::text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::ScheduledTasks => [
            scheduled_text(cx).section,
            scheduled_text(cx).section_help,
            scheduled_text(cx).keywords,
        ],
        Item::Providers => [
            providers_text(cx).providers.section,
            providers_text(cx).providers.section_help,
            providers_text(cx).providers.keywords,
        ],
        Item::Skills => {
            let t = custom_skills::text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::McpServers => {
            let t = mcp_servers::text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::Hooks => {
            let t = custom_hooks::text(cx);
            [t.title, t.help, t.keywords]
        }
        Item::Version => {
            let t = tern_updater_view::text::t(cx);
            [t.version, t.section_help, t.version_keywords]
        }
        Item::AutoSwitchClaude => [
            providers_text(cx).accounts.auto_switch,
            providers_text(cx).accounts.auto_switch_help,
            providers_text(cx).accounts.keywords,
        ],
        Item::ClaudeReturnToHigher => [
            providers_text(cx).accounts.return_to_higher,
            providers_text(cx).accounts.return_to_higher_help,
            providers_text(cx).accounts.order_keywords,
        ],
        Item::ClaudeAccounts => [
            providers_text(cx).accounts.section,
            providers_text(cx).accounts.section_help,
            providers_text(cx).accounts.keywords,
        ],
        Item::Shortcut(_) => ["", "", ""],
    }
}

/// What the page asks of the workspace.
pub enum SettingsEvent {
    /// Back to the app.
    Close,
}

pub struct SettingsPage {
    given: Entity<Given>,
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    xcode: Entity<XcodeSetting>,
    /// The section the user chose, shown while the search finds it.
    chosen: Section,
    /// The section drawn last.
    shown: Option<Section>,
    docker_cli: Entity<DockerCliSetting>,
    node: Entity<NodeSetting>,
    /// The keyboard shortcuts section.
    shortcuts: Entity<tern_shortcuts_view::ShortcutsView>,
    git_cli: Entity<GitCliSetting>,
    /// The scheduled tasks section.
    scheduled: Entity<ScheduledTasksView>,
    /// The providers section.
    providers: Entity<ProvidersView>,
    skills: Entity<tern_providers_view::custom_skills::SkillsView>,
    mcp_servers: Entity<tern_conversation_view::mcp_servers::McpServersView>,
    hooks: Entity<tern_providers_view::custom_hooks::HooksView>,
    backup: Entity<BackupView>,
    source_control: Entity<tern_git_view::source_control::SourceControlView>,
    new_threads: Entity<tern_providers_view::new_thread_defaults::NewThreadsView>,
    themes: Entity<tern_themes_view::ThemesView>,
    /// Scrolls the shown section.
    scroll: ScrollHandle,
    /// Scrolls the account page independently of the provider list.
    provider_detail_scroll: ScrollHandle,
    /// The card under Appearance that stars tern on GitHub.
    star: Entity<StarCard>,
    performance: Entity<PerformanceView>,
    _changes: [Subscription; 10],
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    /// `content` has the providers of the server on screen and the Claude accounts. `backup` is
    /// one for as long as tern runs: an export goes on when the settings close.
    pub fn new(
        given: Entity<Given>,
        content: Entity<Content>,
        tasks: Entity<Tasks>,
        backup: Entity<BackupView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).settings_search));
        let typing = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                if !this.search.read(cx).value().trim().is_empty() {
                    this.new_threads
                        .update(cx, |view, cx| view.set_project(None, cx));
                }
                this.dismiss_theme_editor(cx);
                this.reset_provider_detail(cx);
                cx.notify();
            }
        });
        // A setting changed from a menu shows here at once, in its language.
        let prefs = cx.observe_global_in::<Prefs>(window, |this, window, cx| {
            let t = t(cx);
            this.search.update(cx, |search, cx| {
                search.set_placeholder(t.settings_search, window, cx)
            });
            this.shortcuts
                .update(cx, |view, cx| view.relabel(window, cx));
            cx.notify();
        });
        let server = cx.subscribe_in(&given, window, |this, _, _: &given::Changed, window, cx| {
            this.leave_hidden_section(window, cx);
            cx.notify();
        });
        let lock = cx.observe_global_in::<workspace::NodeLock>(window, |this, window, cx| {
            if workspace::is_locked(cx) {
                // The section on screen stays as it is, without the search
                // that may have found it, which is off now.
                this.chosen = this.shown.unwrap_or(this.chosen).or_open(true);
                this.search
                    .update(cx, |search, cx| search.set_value("", window, cx));
            }
            cx.notify();
        });
        let agents = cx.subscribe(&content, |_, _, changed, cx| match changed {
            Changed::Providers | Changed::Accounts => cx.notify(),
            // Only the section of the agents shows these, and it draws itself again.
            Changed::Adding | Changed::Installing => {}
        });
        let star = cx.new(|cx| {
            let given = given.clone();
            let host = move |cx: &App| github_star::LocalServer {
                backend: given.read(cx).this_computer(cx).cloned(),
                on_screen: given.read(cx).on_this_computer(cx),
            };
            StarCard::new(host, cx)
        });
        let connecting = cx.subscribe_in(
            &star,
            window,
            |this, _, _: &github_star::OpenSourceControl, window, cx| {
                this.show_source_control(window, cx)
            },
        );
        // Whether macOS lets tern notify, which the user may have changed.
        tern_notifications_view::notify::refresh_permission(cx);
        let asking = cx.observe_global::<NotificationPermission>(|_, cx| cx.notify());
        let delivery = cx.observe_global::<DesktopDelivery>(|_, cx| cx.notify());
        // Whether a device's frame can be drawn, which its switch says.
        let checked =
            cx.observe_global::<tern_devices_view::xcode::XcodeStatus>(|_, cx| cx.notify());
        let xcode = cx.new(|cx| XcodeSetting::new(window, cx));
        let docker_cli = cx.new(|cx| DockerCliSetting::new(window, cx));
        let node = cx.new(|cx| NodeSetting::new(window, cx));
        let focus_handle = cx.focus_handle();
        let shortcuts = shortcuts::view(focus_handle.clone(), window, cx);
        let git_cli = cx.new(|cx| GitCliSetting::new(window, cx));
        let scroll = ScrollHandle::new();
        let minutes = {
            let given = given.clone();
            move |item, cx: &App| limits::agent_minutes(item, &given, cx)
        };
        let providers = cx.new(|cx| ProvidersView::new(content.clone(), minutes, window, cx));
        let account_page = cx.subscribe(&providers, |this, _, _: &AccountPageChanged, cx| {
            this.provider_detail_scroll
                .set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        let chosen = match workspace::is_locked(cx) {
            true => Section::WITHOUT_NODE[0],
            false => Section::Appearance,
        };
        Self {
            focus_handle,
            search,
            xcode,
            chosen,
            shown: Some(chosen),
            docker_cli,
            node,
            shortcuts,
            git_cli,
            scheduled: cx.new(|cx| ScheduledTasksView::new(tasks, cx)),
            providers,
            skills: custom_skills::view(&given, &content, cx),
            mcp_servers: mcp_servers::view(&given, cx),
            hooks: custom_hooks::view(&given, &content, cx),
            backup,
            source_control: source_control::view(given.clone(), content.clone(), window, cx),
            new_threads: new_thread_defaults::view(&given, &content, cx),
            given,
            themes: themes::view(cx),
            scroll,
            provider_detail_scroll: ScrollHandle::new(),
            star,
            performance: cx.new(|_| PerformanceView::default()),
            _changes: [
                typing,
                prefs,
                server,
                checked,
                asking,
                delivery,
                agents,
                account_page,
                connecting,
                lock,
            ],
        }
    }

    /// Opens Claude Code's accounts from the thread's usage controls.
    pub fn show_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_theme_editor(cx);
        self.chosen = Section::Providers;
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.providers
            .update(cx, |view, cx| view.show_claude_accounts(window, cx));
        cx.notify();
    }

    fn reset_provider_detail(&self, cx: &mut App) {
        self.providers.update(cx, ProvidersView::reset_account_page);
    }

    /// Shows the scheduled tasks, and the form for a new one when `new`
    /// says so.
    pub fn show_scheduled_tasks(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_theme_editor(cx);
        self.reset_provider_detail(cx);
        self.chosen = Section::ScheduledTasks;
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        if new {
            // The workspace that asks is still being updated, and the form
            // reads it.
            let view = self.scheduled.clone();
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.open_form(None, window, cx))
            });
        }
        cx.notify();
    }

    pub(crate) fn show_project_thread_defaults(
        &mut self,
        project: ServerProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chosen = Section::NewThreads;
        self.dismiss_theme_editor(cx);
        self.reset_provider_detail(cx);
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.new_threads.update(cx, |view, cx| {
            view.set_project(Some(new_thread_defaults::project(project)), cx)
        });
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn project_thread_defaults_changed(&mut self, cx: &mut Context<Self>) {
        self.new_threads.update(cx, |view, cx| {
            if view.project_open() {
                cx.notify();
            }
        });
    }

    /// Shows the source control settings, where GitHub is connected. The
    /// GitHub star card asks again when it shows next.
    pub fn show_source_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_theme_editor(cx);
        self.reset_provider_detail(cx);
        self.cancel_recording(cx);
        self.chosen = Section::SourceControl;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.scroll.set_offset(point(px(0.), px(0.)));
        github_star::forget(cx);
        cx.notify();
    }

    /// The server on screen, whose use the Performance section shows.
    pub(crate) fn set_performance_server(
        &mut self,
        server: Option<tern_backend::Session>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.performance
            .update(cx, |view, cx| view.set_server(server, name, cx));
    }

    pub(crate) fn show_performance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Performance, window, cx);
    }

    /// Shows the section with the workflows' switch.
    pub(crate) fn show_labs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Labs, window, cx);
    }

    fn show_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_theme_editor(cx);
        self.reset_provider_detail(cx);
        self.cancel_recording(cx);
        self.chosen = section;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Goes to Labs, where workflows are turned on, from their section once it
    /// is not there any more: they were turned off, or another server shows.
    /// It stays there when the section comes back.
    fn leave_hidden_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workflows = self.given.read(cx).runs_workflows();
        if Section::offered(workflows).any(|section| section == self.chosen) {
            return;
        }
        self.chosen = Section::Labs;
        self.scroll.set_offset(point(px(0.), px(0.)));
        // A control that had the focus is gone, and Esc still has to reach the
        // page.
        let searching = self.search.focus_handle(cx).is_focused(window);
        if !searching && self.focus_handle.contains_focused(window, cx) {
            self.focus(window, cx);
        }
    }

    /// Stops recording a shortcut, leaving it as it was.
    fn cancel_recording(&self, cx: &mut App) {
        self.shortcuts
            .update(cx, |view, cx| view.cancel_recording(cx));
    }

    fn is_recording(&self, cx: &App) -> bool {
        self.shortcuts.read(cx).is_recording()
    }

    /// Takes focus, so Esc reaches the page.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub(crate) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    /// Takes focus, unless something of the page that is still drawn has it.
    pub fn keep_focus(&self, window: &mut Window, cx: &mut App) {
        let searching = self.search.focus_handle(cx).is_focused(window);
        let gone = searching && workspace::is_locked(cx);
        if gone || !self.focus_handle.contains_focused(window, cx) {
            self.focus(window, cx);
        }
    }

    /// Whether the section on screen stays there while tern is held to its
    /// start screen.
    pub fn stays_without_node(&self) -> bool {
        self.shown.is_some_and(|section| section.opens(true))
    }

    /// Ends what the page would leave behind, as it closes without the user.
    pub fn leave(&self, cx: &mut App) {
        self.dismiss_theme_editor(cx);
        self.cancel_recording(cx);
    }

    /// Puts the cursor in the settings search with its text selected, as
    /// Cmd-F does on the page. The shortcuts' own search keeps it while it
    /// has it.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if workspace::is_locked(cx) {
            return;
        }
        let shortcut_search = self.shortcuts.read(cx).search().clone();
        let search = if shortcut_search.focus_handle(cx).is_focused(window) {
            &shortcut_search
        } else {
            &self.search
        };
        search.update(cx, |search, cx| {
            search.focus(window, cx);
            search.select_all(window, cx);
        });
        cx.notify();
    }

    fn search_on_slash(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_search_slash(event)
            || self.is_recording(cx)
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || window.has_active_prompt()
            // GPUI inputs (including textareas and editors) share the Input context.
            || window
                .context_stack()
                .iter()
                .any(|context| context.contains("Input") || context.contains("PopupMenu"))
        {
            return;
        }
        cx.stop_propagation();
        self.focus_search(window, cx);
    }

    fn dismiss_theme_editor(&self, cx: &mut App) -> bool {
        self.themes.update(cx, |view, cx| view.dismiss(cx))
    }

    /// Esc leaves the focused editor or detail page before closing Settings.
    fn escape(&mut self, _: &crate::CloseSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_recording(cx) {
            self.cancel_recording(cx);
            return;
        }
        let shortcut_search = self.shortcuts.read(cx).search().clone();
        let searching = [&self.search, &shortcut_search]
            .iter()
            .any(|search| search.focus_handle(cx).is_focused(window));
        if searching {
            self.focus_handle.focus(window, cx);
            return;
        }
        if self.dismiss_theme_editor(cx) {
            self.focus_handle.focus(window, cx);
            return;
        }
        if self
            .providers
            .update(cx, |view, cx| view.back_to_overview(window, cx))
        {
            return;
        }
        cx.emit(SettingsEvent::Close);
    }

    fn render_sections(
        &self,
        found: &[(Section, Vec<Item>)],
        shown: Option<Section>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let locked = workspace::is_locked(cx);
        // As Orca's settings list: a muted heading over each group, and a
        // row per section with its icon, filled while it shows.
        let headings = groups(t).into_iter().filter_map(|(heading, sections)| {
            let listed: Vec<Section> = sections
                .iter()
                .copied()
                .filter(|section| found.iter().any(|(found, _)| found == section))
                .collect();
            (!listed.is_empty()).then(|| {
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .px_3()
                            .text_size(px(11.))
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(heading),
                    )
                    .child(v_flex().gap_1().children(listed.into_iter().map(|section| {
                        let current = shown == Some(section);
                        let works = section.opens(locked);
                        h_flex()
                            .id(section.title(cx))
                            .debug_selector(|| format!("settings-section-{section:?}"))
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .text_sm()
                            .map(|this| {
                                if current {
                                    this.font_medium()
                                } else {
                                    this.text_color(theme.sidebar_foreground.opacity(0.6))
                                }
                            })
                            .map(|this| {
                                if !works {
                                    // The room of the others' border.
                                    return this
                                        .border_1()
                                        .border_color(transparent_black())
                                        .opacity(0.5);
                                }
                                // The thread sidebar's row.
                                let hover = theme.sidebar_foreground;
                                look::picked_with_hover(
                                    this,
                                    current,
                                    move |style| style.text_color(hover),
                                    cx,
                                )
                                .cursor_pointer()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if section != Section::Appearance {
                                            this.dismiss_theme_editor(cx);
                                        }
                                        this.reset_provider_detail(cx);
                                        this.chosen = section;
                                        this.new_threads
                                            .update(cx, |view, cx| view.set_project(None, cx));
                                        this.cancel_recording(cx);
                                        cx.notify();
                                    },
                                ))
                            })
                            .child(Icon::new(section.icon()).size_4().flex_none())
                            .child(div().min_w_0().truncate().child(section.title(cx)))
                    })))
            })
        });
        v_flex()
            .w(px(280.))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                // As tall as the page's title row, so their borders meet.
                h_flex()
                    .flex_none()
                    .h(px(HEADER_HEIGHT))
                    .px_3()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        // A ghost button across the row, its label at the
                        // start as Orca's.
                        h_flex()
                            .id("back-to-app")
                            .w_full()
                            .h(px(32.))
                            .px_2()
                            .gap_2()
                            .rounded(theme.radius)
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|this| {
                                this.bg(look::hover_fill(cx)).text_color(theme.foreground)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_theme_editor(cx);
                                cx.emit(SettingsEvent::Close);
                            }))
                            .child(Icon::new(IconName::ArrowLeft).size_4())
                            .child(t.back_to_app),
                    ),
            )
            .child(
                // 8px in and 8px down, as the thread sidebar's search row,
                // so the two search icons sit in the same place.
                div()
                    .flex_none()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(look::search_input(&self.search, cx).disabled(locked)),
            )
            .child(
                v_flex()
                    .id("settings-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_4()
                    .gap_5()
                    .children(headings),
            )
            .into_any_element()
    }

    fn render_item(&self, item: Item, cx: &App) -> AnyElement {
        let t = t(cx);
        let prefs = prefs::get(cx);
        let [label, help, _] = item_texts(item, cx);
        let control = match item {
            Item::CustomThemes => return self.themes.clone().into_any_element(),
            Item::Theme => choices(
                "theme",
                [
                    (Appearance::System, t.appearance_system),
                    (Appearance::Light, t.appearance_light),
                    (Appearance::Dark, t.appearance_dark),
                ],
                prefs.appearance,
                |choice, cx| {
                    prefs::set_appearance(choice, cx);
                    crate::set_menus(cx);
                },
                cx,
            ),
            Item::Language => look::picker(
                "language",
                // Each language goes by its own name, so it reads in any language.
                vec![
                    (Language::System, t.language_system.into()),
                    (Language::English, "English".into()),
                    (Language::Korean, "한국어".into()),
                ],
                prefs.language,
                |choice, cx| {
                    prefs::set_language(choice, cx);
                    crate::set_menus(cx);
                },
            ),
            Item::TextSize => look::picker(
                "text-size",
                TextSize::all()
                    .map(|size| {
                        let label = (t.text_size_choice)(size.get(), size == TextSize::DEFAULT);
                        (size, label.into())
                    })
                    .collect(),
                prefs.text_size,
                prefs::set_text_size,
            ),
            Item::Sidebar(item) => return tern_sidebar_view::settings::row(item, cx),
            Item::ListingsOpenOn => {
                return tern_listings_view::settings::row(
                    prefs.listings_open_on,
                    prefs::set_listings_open_on,
                    cx,
                );
            }
            Item::Conversation(item) => {
                return conversation_settings::row(item, &conversation(&prefs), cx);
            }
            Item::Composer(item) => {
                return composer_settings::row(
                    item,
                    &composer(&prefs, self.given.read(cx), cx),
                    cx,
                );
            }
            Item::UnloadTabs => return tern_preview_view::settings::unload_row(cx),
            Item::BrowserData => return tern_preview_view::settings::data_row(cx),
            Item::OpenLinks => {
                return tern_preview_view::settings::row(
                    prefs.open_links_with,
                    |choice, cx| {
                        prefs::set_open_links_with(choice, cx);
                        crate::set_menus(cx);
                    },
                    cx,
                );
            }
            Item::Devices(item) => {
                return device_settings::row(item, &self.devices(&prefs, cx), cx);
            }
            Item::Limits(item) => {
                return limit_settings::row(
                    item,
                    self.given.read(cx).settings(),
                    &self.given.read(cx).asks().update,
                    cx,
                );
            }
            Item::Workflows(item) => {
                return workflows::row(item, self.given.read(cx), cx);
            }
            Item::Server(item) => return limits::row(item, &self.given, cx),
            Item::Notifications(item) => return tern_notifications_view::settings::row(item, cx),
            Item::PreventSleep => return power::row(self.given.read(cx), cx),
            Item::GitCli => return self.git_cli.clone().into_any_element(),
            Item::DockerCli => return self.docker_cli.clone().into_any_element(),
            Item::NodePath => return self.node.clone().into_any_element(),
            // Where the update stands changes under it, so its help is
            // written as it draws.
            Item::Version => {
                let phase = updater::phase(cx);
                let help = tern_updater_view::version_help(phase, cx);
                let control = tern_updater_view::version_control(phase, cx, updater::act);
                return tern_ui::look::setting_row_titled(
                    tern_updater_view::version_title(updater::running(), cx),
                    Some(help),
                    control,
                    cx,
                );
            }
            // The sections draw these themselves.
            Item::Shortcut(_)
            | Item::Backup
            | Item::ScheduledTasks
            | Item::Providers
            | Item::Skills
            | Item::McpServers
            | Item::Hooks
            | Item::SourceControl
            | Item::NewThreads
            | Item::AutoSwitchClaude
            | Item::ClaudeReturnToHigher
            | Item::ClaudeAccounts => {
                return div().into_any_element();
            }
        };
        look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
    }

    /// The device settings as they are, for their rows.
    fn devices(&self, prefs: &Prefs, cx: &App) -> device_settings::Settings<'_> {
        let given = self.given.read(cx);
        device_settings::Settings {
            xcode: &self.xcode,
            auto_float: prefs.auto_float,
            // It is this Mac's server's setting, which the server on screen
            // shows only when it is that one.
            mac_app_agents: if given.on_this_computer(cx) {
                given.settings().map_or(MacAppAgents::Unknown, |settings| {
                    MacAppAgents::Set(settings.enable_agent_mac_app_access)
                })
            } else {
                MacAppAgents::Elsewhere
            },
            save_auto_float: prefs::set_auto_float,
            save_mac_app_agents: given.asks().update.with(|on| SettingsPatch {
                enable_agent_mac_app_access: Some(on),
                ..SettingsPatch::default()
            }),
        }
    }
}

/// The conversation's settings as they are, for their rows.
fn conversation(prefs: &Prefs) -> conversation_settings::Settings {
    conversation_settings::Settings {
        chat_width: prefs.chat_width,
        show_message_rail: prefs.show_message_rail,
        chat_diagrams: prefs.chat_diagrams,
        open_files_with: prefs.open_files_with,
        open_html_files_with: prefs.open_html_files_with,
        auto_save: prefs.auto_save,
        minimap: prefs.minimap,
        save_chat_width: prefs::set_chat_width,
        save_message_rail: prefs::set_show_message_rail,
        save_chat_diagrams: prefs::set_chat_diagrams,
        save_open_files_with: |choice, cx| {
            prefs::set_open_files_with(choice, cx);
            crate::set_menus(cx);
        },
        save_open_html_files_with: |choice, cx| {
            prefs::set_open_html_files_with(choice, cx);
            crate::set_menus(cx);
        },
        save_auto_save: prefs::set_auto_save,
        save_minimap: prefs::set_minimap,
    }
}

/// The composer's settings as they are, for their rows.
fn composer(prefs: &Prefs, given: &Given, cx: &App) -> composer_settings::Settings {
    composer_settings::Settings {
        continue_markdown_lists: prefs.continue_markdown_lists,
        suggestions: (given.settings()).map(|settings| settings.prompt_suggestions_enabled),
        skills_in_slash_menu: prefs.skills_in_slash_menu,
        follow_up: prefs.follow_up,
        follow_up_shortcut: crate::keymap::symbols_for("composer.sendAlternate", cx),
        save_continue_markdown_lists: prefs::set_continue_markdown_lists,
        save_suggestions: given.asks().update.with(|on| SettingsPatch {
            prompt_suggestions_enabled: Some(on),
            ..SettingsPatch::default()
        }),
        save_skills_in_slash_menu: prefs::set_skills_in_slash_menu,
        save_follow_up: prefs::set_follow_up,
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let query = self.search.read(cx).value().to_string();
        let shortcuts = self.shortcuts.read(cx).rows(cx);
        let searchable = searchable(
            Section::offered(self.given.read(cx).runs_workflows()),
            |section| [section.title(cx), section.help(cx)],
            |item| match item {
                Item::Shortcut(index) => {
                    let row = &shortcuts[index];
                    vec![
                        row.label.as_str(),
                        row.binding.command.id,
                        row.written.as_str(),
                        row.shown.as_str(),
                    ]
                }
                _ => item_texts(item, cx).to_vec(),
            },
        );
        let found = search::find(&query, &searchable);
        let locked = workspace::is_locked(cx);
        let shown = search::shown(self.chosen.or_open(locked), &found);
        self.shown = shown;
        self.performance.update(cx, |view, cx| {
            view.follow(shown == Some(Section::Performance), cx)
        });
        self.backup.update(cx, |view, cx| {
            view.follow(shown == Some(Section::Backup), cx)
        });
        let provider_detail =
            shown == Some(Section::Providers) && self.providers.read(cx).account_page_open();
        let sections = self.render_sections(&found, shown, cx);

        let (title, content) = match shown {
            Some(section) => {
                let project_defaults =
                    section == Section::NewThreads && self.new_threads.read(cx).project_open();
                let (title, help) = if project_defaults {
                    let text = new_thread_defaults::text(cx);
                    (text.project_title, text.project_help)
                } else {
                    (section.title(cx), section.help(cx))
                };
                let items = found
                    .iter()
                    .find(|(found, _)| *found == section)
                    .map(|(_, items)| items.clone())
                    .unwrap_or_default();
                let body: Vec<AnyElement> = if section == Section::ScheduledTasks {
                    vec![self.scheduled.clone().into_any_element()]
                } else if section == Section::Performance {
                    // Above what changes its height every two seconds.
                    let rows = items.into_iter().map(|item| self.render_item(item, cx));
                    let live = div().pt_4().child(self.performance.clone());
                    rows.chain([live.into_any_element()]).collect()
                } else if section == Section::SourceControl {
                    // The rows the search finds, then the rest of the
                    // server's settings, which draw their own.
                    let mut body: Vec<AnyElement> = items
                        .iter()
                        .filter(|item| **item != Item::SourceControl)
                        .map(|item| self.render_item(*item, cx))
                        .collect();
                    if items.contains(&Item::SourceControl) {
                        body.push(self.source_control.clone().into_any_element());
                    }
                    body
                } else if section == Section::NewThreads {
                    vec![self.new_threads.clone().into_any_element()]
                } else if section == Section::Providers {
                    let check = Item::Server(ServerItem::Agents(Minutes::CheckAgents));
                    let check = (items.contains(&check) && !provider_detail)
                        .then(|| self.render_item(check, cx));
                    let cards = self.providers.clone().into_any_element();
                    [cards].into_iter().chain(check).collect()
                } else if section == Section::Skills {
                    vec![self.skills.clone().into_any_element()]
                } else if section == Section::McpServers {
                    vec![self.mcp_servers.clone().into_any_element()]
                } else if section == Section::Hooks {
                    vec![self.hooks.clone().into_any_element()]
                } else if section == Section::Backup {
                    vec![self.backup.clone().into_any_element()]
                } else if section == Section::Shortcuts {
                    let found: Vec<usize> = items
                        .iter()
                        .filter_map(|item| match item {
                            Item::Shortcut(index) => Some(*index),
                            _ => None,
                        })
                        .collect();
                    self.shortcuts.update(cx, |view, _| view.set_found(found));
                    vec![self.shortcuts.clone().into_any_element()]
                } else {
                    items
                        .into_iter()
                        .map(|item| self.render_item(item, cx))
                        .collect()
                };
                let show_star_prompt = section == Section::Appearance && query.trim().is_empty();
                let star_card = show_star_prompt.then(|| self.star.clone());
                (
                    Some(title),
                    v_flex()
                        .debug_selector(|| format!("settings-shown-{section:?}"))
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .px_8()
                        .pt_6()
                        .pb_24()
                        // The section's title and what it holds, as Orca
                        // heads a group of settings.
                        .when(!section.heads_itself(), |this| {
                            this.child(
                                look::section_heading(title, help, None, cx)
                                    .pb_2()
                                    // Why the other sections are off.
                                    .children(locked.then(|| {
                                        let t = tern_connections_view::text::t(cx);
                                        div().text_xs().child(t.lock_other_settings)
                                    })),
                            )
                        })
                        .children(body)
                        .children(star_card)
                        .into_any_element(),
                )
            }
            None => (
                None,
                div()
                    .text_color(cx.theme().muted_foreground)
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .px_8()
                    .pt_6()
                    .text_sm()
                    .child((t.no_settings_found)(query.trim()))
                    .into_any_element(),
            ),
        };
        let theme = cx.theme();

        h_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::search_on_slash))
            .on_action(cx.listener(Self::escape))
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .child(sections)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        // The title lines up with the centered column below.
                        h_flex()
                            .flex_none()
                            .h(px(HEADER_HEIGHT))
                            .justify_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                // Orca's breadcrumb: the page, then the
                                // section, on one line.
                                h_flex()
                                    .w_full()
                                    .max_w(px(CONTENT_WIDTH))
                                    .px_8()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.muted_foreground)
                                            .child(t.settings_title),
                                    )
                                    .children(title.map(|title| {
                                        h_flex()
                                            .min_w_0()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_color(theme.muted_foreground)
                                                    .child("/"),
                                            )
                                            .child(div().min_w_0().truncate().child(title))
                                    })),
                            ),
                    )
                    .child(
                        // A wide window centers the column instead of
                        // leaving it against the section list.
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(if provider_detail {
                                &self.provider_detail_scroll
                            } else {
                                &self.scroll
                            })
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(content),
                    ),
            )
    }
}

/// How the page stands, for the tests of the window.
#[cfg(test)]
pub(crate) struct Standing {
    /// The section drawn last, by its name in the code.
    pub(crate) shown: Option<String>,
    /// Whether a theme is edited.
    pub(crate) theme: bool,
    /// Whether the page of an agent's accounts is open.
    pub(crate) account: bool,
    /// Whether a shortcut is recorded.
    pub(crate) recording: bool,
    /// Whether the section shows the defaults of a project.
    pub(crate) project: bool,
    pub(crate) query: String,
    /// How far up the section is scrolled, which is not over 0.
    pub(crate) top: Pixels,
}

#[cfg(test)]
impl SettingsPage {
    /// `page` is the page itself, which edits no theme: its section does.
    pub(crate) fn standing(&self, page: EntityId, cx: &App) -> Standing {
        Standing {
            shown: self.shown.map(|section| format!("{section:?}")),
            theme: prefs::themes::preview_in_use(page, cx),
            account: self.providers.read(cx).account_page_open(),
            recording: self.is_recording(cx),
            project: self.shown == Some(Section::NewThreads)
                && self.new_threads.read(cx).project_open(),
            query: self.search.read(cx).value().to_string(),
            top: self.scroll.offset().y,
        }
    }

    pub(crate) fn scroll_down(&self, by: Pixels) {
        self.scroll.set_offset(point(px(0.), -by));
    }
}

/// The widest the settings column gets, as Orca's `max-w-[784px]`.
const CONTENT_WIDTH: f32 = 784.;

/// The height of the page's title row and of the Back row beside it, as
/// Orca's `h-12`.
const HEADER_HEIGHT: f32 = 48.;

fn is_search_slash(event: &KeyDownEvent) -> bool {
    let key = &event.keystroke;
    let modifiers = key.modifiers;
    // Some layouts type '/' with Shift. Look at the typed character, which
    // is also absent on keys the platform is still composing.
    !event.is_held
        && key.key_char.as_deref() == Some("/")
        && !modifiers.control
        && !modifiers.alt
        && !modifiers.platform
        && !modifiers.function
}

#[cfg(test)]
mod tests {
    use super::{
        ComposerItem, ConversationItem, DeviceItem, Item, KeyDownEvent, Keystroke, Minutes,
        Modifiers, Section, ServerItem, WorkflowItem, composer_settings, given, groups,
        is_search_slash, search, searchable, themes,
    };
    use crate::l10n;
    use gpui_kit::TestAppContext;
    use tern_protocol::server::ServerSettings;

    #[test]
    fn xcode_is_a_device_setting_only_on_macos() {
        const XCODE: Item = Item::Devices(DeviceItem::Xcode);
        let holding: Vec<Section> = Section::ALL
            .into_iter()
            .filter(|section| section.items().contains(&XCODE))
            .collect();
        let expected = if cfg!(target_os = "macos") {
            vec![Section::Devices]
        } else {
            Vec::new()
        };
        assert_eq!(holding, expected);
        // The search finds the setting only where the section lists it.
        let sections = searchable(
            Section::ALL,
            |_| ["", ""],
            |item| match item {
                XCODE => vec!["Xcode"],
                _ => Vec::new(),
            },
        );
        let found = search::find("xcode", &sections);
        let expected = if cfg!(target_os = "macos") {
            vec![(Section::Devices, vec![XCODE])]
        } else {
            Vec::new()
        };
        assert_eq!(found, expected);
        // The other device settings stay on every platform.
        assert_eq!(
            Section::Devices.items()[..3],
            [
                DeviceItem::DeviceFrame,
                DeviceItem::SimulatorKeyboard,
                DeviceItem::AutoFloat
            ]
            .map(Item::Devices)
        );
    }

    #[test]
    fn custom_themes_are_part_of_appearance() {
        let listed: Vec<Section> = groups(&l10n::EN)
            .into_iter()
            .flat_map(|(_, sections)| sections.iter().copied())
            .collect();
        assert_eq!(listed.len(), Section::ALL.len());
        assert!(Section::ALL.iter().all(|section| listed.contains(section)));
        let holding: Vec<Section> = Section::ALL
            .into_iter()
            .filter(|section| section.items().contains(&Item::CustomThemes))
            .collect();
        assert_eq!(holding, vec![Section::Appearance]);
        assert_eq!(
            Section::Appearance.items().last(),
            Some(&Item::CustomThemes)
        );
    }

    #[test]
    fn a_theme_search_shows_appearance_with_the_custom_themes() {
        let queries: [&[&str]; 2] = [
            &["theme", "palette", "import", "VS Code"],
            &["테마", "팔레트", "가져오기"],
        ];
        for ((strings, text), queries) in [&l10n::EN, &l10n::KO]
            .into_iter()
            .zip(themes::every_language())
            .zip(queries)
        {
            let sections = searchable(
                Section::ALL,
                |section| match section {
                    Section::Appearance => {
                        [strings.section_appearance, strings.section_appearance_help]
                    }
                    _ => ["", ""],
                },
                |item| match item {
                    Item::CustomThemes => vec![text.title, text.help, text.keywords],
                    _ => Vec::new(),
                },
            );
            for &query in queries {
                let found = search::find(query, &sections);
                assert_eq!(
                    search::shown(Section::Sidebar, &found),
                    Some(Section::Appearance),
                    "{query}"
                );
                assert!(found[0].1.contains(&Item::CustomThemes), "{query}");
            }
        }
    }

    #[gpui_kit::test]
    fn sleep_is_searchable_in_general_in_both_languages(cx: &mut TestAppContext) {
        for (locale, query) in [
            (tern_l10n::Locale::English, "battery"),
            (tern_l10n::Locale::Korean, "절전"),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                assert!(super::groups(super::t(cx))[0].1.contains(&Section::Power));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                assert!(
                    search::find(query, &sections)
                        .iter()
                        .any(|(section, items)| {
                            *section == Section::Power && items.contains(&Item::PreventSleep)
                        })
                );
            });
        }
    }

    #[gpui_kit::test]
    fn what_the_server_goes_by_is_found_in_both_languages(cx: &mut TestAppContext) {
        let (sidebar, git, agents) = (
            (Section::Sidebar, ServerItem::SettleAfter),
            (Section::SourceControl, ServerItem::FetchRemotes),
            (Section::Providers, ServerItem::Agents(Minutes::CheckAgents)),
        );
        let idle = (Section::Performance, ServerItem::Agents(Minutes::StopIdle));
        let claude = (
            Section::Providers,
            ServerItem::Agents(Minutes::StopFailingClaude),
        );
        let antigravity = (
            Section::Providers,
            ServerItem::Agents(Minutes::StopSilentAntigravity),
        );
        let notice = (Section::Ai, ServerItem::Agents(Minutes::SayNoResponse));
        let watch = (Section::SourceControl, ServerItem::WatchComments);
        let lines = (Section::Performance, ServerItem::TerminalLines);
        for (locale, queries) in [
            (
                tern_l10n::Locale::English,
                vec![
                    ("inactive", sidebar),
                    ("fetch", git),
                    ("interval", agents),
                    ("idle", idle),
                    ("outage", claude),
                    ("hang", antigravity),
                    ("claude retry", claude),
                    ("antigravity agy", antigravity),
                    ("responding", notice),
                    ("bot", watch),
                    ("scrollback", lines),
                    ("history", lines),
                ],
            ),
            (
                tern_l10n::Locale::Korean,
                vec![
                    ("완료됨", sidebar),
                    ("페치", git),
                    ("간격", agents),
                    ("쉬는", idle),
                    ("유휴", idle),
                    ("장애", claude),
                    ("먹통", antigravity),
                    ("클로드", claude),
                    ("안티그래비티", antigravity),
                    ("응답 없음", notice),
                    ("지켜보기", watch),
                    ("감시", watch),
                    ("스크롤", lines),
                    ("기록", lines),
                ],
            ),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for (query, (section, item)) in queries {
                    let found = search::find(query, &sections);
                    let rows = found.iter().find(|(found, _)| *found == section);
                    let found = rows.is_some_and(|(_, items)| items.contains(&Item::Server(item)));
                    assert!(found, "{query}");
                }
            });
        }
    }

    #[gpui_kit::test]
    fn how_workflows_go_is_there_only_while_the_server_runs_them(cx: &mut TestAppContext) {
        let saying = |on| {
            Some(ServerSettings {
                workflows_enabled: on,
                ..ServerSettings::default()
            })
        };
        // What the server does not say yet counts as off.
        let servers = [(None, false), (saying(false), false), (saying(true), true)];
        let confirms = [WorkflowItem::ConfirmPublishing];
        let publishing = [
            WorkflowItem::AgentsStart,
            WorkflowItem::TriggersStart,
            WorkflowItem::ConfirmPublishing,
        ];
        let limit = [WorkflowItem::AgentLimit];
        for (locale, workflow, autonomy, draft, parallel) in [
            (
                tern_l10n::Locale::English,
                "workflow",
                "autonomy",
                "draft",
                "parallel",
            ),
            (
                tern_l10n::Locale::Korean,
                "워크플로우",
                "자율",
                "초안",
                "병렬",
            ),
        ] {
            for (server, runs) in servers.clone() {
                cx.update(|cx| {
                    cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                    let sections = searchable(
                        Section::offered(given::runs_workflows(server.as_ref())),
                        |section| [section.title(cx), section.help(cx)],
                        |item| super::item_texts(item, cx).to_vec(),
                    );
                    let listed = search::find("", &sections).len();
                    assert_eq!(listed, Section::ALL.len() - usize::from(!runs));
                    let own = |items: &[WorkflowItem]| {
                        let items = items.iter().copied().map(Item::Workflows).collect();
                        runs.then_some((Section::Workflows, items))
                    };
                    let switch = vec![Item::Workflows(WorkflowItem::Enabled)];
                    for (query, own, others) in [
                        // The switch that turns them on is found either way.
                        (
                            workflow,
                            own(&WorkflowItem::SECTION),
                            vec![(Section::Labs, switch)],
                        ),
                        (autonomy, own(&publishing), Vec::new()),
                        (draft, own(&confirms), Vec::new()),
                        (parallel, own(&limit), Vec::new()),
                    ] {
                        let expected: Vec<_> = own.into_iter().chain(others).collect();
                        assert_eq!(search::find(query, &sections), expected, "{query}");
                    }
                });
            }
        }
    }

    #[gpui_kit::test]
    fn browser_rows_are_found_without_opening_a_tab_in_either_language(cx: &mut TestAppContext) {
        for (locale, queries) in [
            (
                tern_l10n::Locale::English,
                [
                    ("clear cookies", Item::BrowserData),
                    ("clear cache", Item::BrowserData),
                    ("incognito", Item::BrowserData),
                    ("hidden tab", Item::UnloadTabs),
                ],
            ),
            (
                tern_l10n::Locale::Korean,
                [
                    ("쿠키 지우기", Item::BrowserData),
                    ("캐시 지우기", Item::BrowserData),
                    ("시크릿", Item::BrowserData),
                    ("숨은 탭", Item::UnloadTabs),
                ],
            ),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for (query, item) in queries {
                    let found = search::find(query, &sections)
                        .iter()
                        .any(|(section, items)| {
                            *section == Section::Browser && items.contains(&item)
                        });
                    assert_eq!(found, tern_preview_view::host::SUPPORTED, "{query}");
                }
            });
        }
    }

    #[gpui_kit::test]
    fn list_settings_search_finds_chat_in_both_languages(cx: &mut TestAppContext) {
        for (locale, queries) in [
            (
                tern_l10n::Locale::English,
                ["chat", "list numbering", "checkbox"],
            ),
            (tern_l10n::Locale::Korean, ["채팅", "목록 번호", "체크박스"]),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| {
                                *section == Section::Chat
                                    && items.contains(&Item::Composer(
                                        ComposerItem::ContinueMarkdownLists,
                                    ))
                            }),
                        "{query}"
                    );
                }
            });
        }
    }

    #[gpui_kit::test]
    fn diagram_settings_search_finds_chat_in_both_languages(cx: &mut TestAppContext) {
        for (locale, queries) in [
            (
                tern_l10n::Locale::English,
                ["mermaid", "flowchart", "diagram"],
            ),
            (
                tern_l10n::Locale::Korean,
                ["머메이드", "순서도", "다이어그램"],
            ),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| {
                                *section == Section::Chat
                                    && items.contains(&Item::Conversation(
                                        ConversationItem::ChatDiagrams,
                                    ))
                            }),
                        "{query}"
                    );
                }
            });
        }
    }

    #[gpui_kit::test]
    fn html_file_settings_search_finds_files_in_both_languages(cx: &mut TestAppContext) {
        for (locale, queries) in [
            (tern_l10n::Locale::English, ["html", "web page", "browser"]),
            (tern_l10n::Locale::Korean, ["HTML", "웹 페이지", "브라우저"]),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| {
                                *section == Section::Files
                                    && items.contains(&Item::Conversation(
                                        ConversationItem::OpenHtmlFiles,
                                    ))
                            }),
                        "{query}"
                    );
                }
            });
        }
    }

    #[gpui_kit::test]
    fn minimap_search_finds_files_in_both_languages(cx: &mut TestAppContext) {
        for (locale, queries) in [
            (tern_l10n::Locale::English, ["minimap", "overview"]),
            (tern_l10n::Locale::Korean, ["미니맵", "미니 맵"]),
        ] {
            cx.update(|cx| {
                cx.set_global(tern_ui::text::ChosenLocale(Some(locale)));
                let sections = searchable(
                    Section::ALL,
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                let minimap = Item::Conversation(ConversationItem::Minimap);
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| *section == Section::Files
                                && items.contains(&minimap)),
                        "{query}"
                    );
                }
            });
        }
    }

    #[gpui_kit::test]
    fn follow_up_help_shows_the_effective_shortcut(cx: &mut TestAppContext) {
        use crate::prefs::Prefs;
        use serde_json::json;
        use tern_l10n::Locale;
        use tern_shortcuts_view::keybindings::Overrides;
        use tern_ui::text::ChosenLocale;

        // The default chord, and a saved Command+Backtick, as each platform
        // writes them.
        let (modifier, default, other) = if cfg!(windows) {
            ("Ctrl", "Ctrl+Enter", "Win+`")
        } else if cfg!(target_os = "linux") {
            ("Ctrl", "Ctrl+Enter", "Super+`")
        } else {
            ("⌘", "⌘⏎", "⌘`")
        };
        cx.update(|cx| {
            for (locale, default_text, override_text) in [
                (
                    Locale::English,
                    format!("You can also press {default}."),
                    format!("You can also press {other}."),
                ),
                (
                    Locale::Korean,
                    format!("{default} 키를 눌러도 돼요."),
                    format!("{other} 키를 눌러도 돼요."),
                ),
            ] {
                cx.set_global(ChosenLocale(Some(locale)));
                let [_, help, _] = super::item_texts(Item::Composer(ComposerItem::FollowUp), cx);
                assert!(help.contains(modifier));
                assert!(!help.contains("Enter"), "{help}");
                for (saved, suffix) in [
                    (json!({}), Some(default_text.as_str())),
                    (
                        json!({"composer.sendAlternate": "cmd-`"}),
                        Some(override_text.as_str()),
                    ),
                    (json!({"composer.sendAlternate": null}), None),
                ] {
                    cx.set_global(Prefs {
                        keybindings: Overrides::read(Some(&saved), crate::keymap::commands()),
                        ..Prefs::default()
                    });
                    let given = given::Given::new(given::Asks::default());
                    let shown = super::composer(&crate::prefs::get(cx), &given, cx);
                    let rendered =
                        composer_settings::follow_up_help(shown.follow_up_shortcut.as_deref(), cx);
                    assert_eq!(rendered, suffix.map(|suffix| format!("{help} {suffix}")));
                }
            }
        });
    }

    #[test]
    fn settings_search_uses_the_typed_slash() {
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "/".into(),
                key_char: Some("/".into()),
                modifiers: Modifiers::none(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(is_search_slash(&event));

        event.keystroke.key = "7".into();
        event.keystroke.modifiers.shift = true;
        assert!(is_search_slash(&event));

        event.keystroke.key = "/".into();
        event.keystroke.key_char = Some("?".into());
        assert!(!is_search_slash(&event));

        event.keystroke.modifiers = Modifiers::none();
        event.keystroke.key_char = None;
        assert!(!is_search_slash(&event));
    }

    #[test]
    fn settings_search_leaves_modifier_shortcuts_and_held_keys_alone() {
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "/".into(),
                key_char: Some("/".into()),
                modifiers: Modifiers::none(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        for modifiers in [
            Modifiers::control(),
            Modifiers::alt(),
            Modifiers::command(),
            Modifiers::function(),
        ] {
            event.keystroke.modifiers = modifiers;
            assert!(!is_search_slash(&event));
        }

        event.keystroke.modifiers = Modifiers::none();
        event.is_held = true;
        assert!(!is_search_slash(&event));
    }
}
