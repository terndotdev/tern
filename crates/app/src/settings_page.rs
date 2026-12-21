//! The settings, as a page in place of the workspace, as Orca shows them: a
//! column of sections with a search on the left, and the chosen section's
//! settings on the right.
//!
//! Every control reads the setting as it is now and writes it through the
//! same calls the menu items use, so the page and the menus stay in step
//! whichever one the user changes.

mod custom_hooks;
mod custom_skills;
mod github_star;
mod mcp_servers;
pub(crate) mod new_thread_defaults;
pub(crate) mod performance;
mod search;
mod shortcuts;
mod source_control;
mod themes;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::dispatch::FollowUp;
use tern_connections::servers::ServerProject;
use tern_conversation::file_links::OpenWith;
use tern_preview::links::OpenLinksWith;
use tern_protocol::server::SettingsPatch;

use crate::l10n::{Strings, t};
use crate::prefs::{self, Appearance, ChatWidth, Language, Prefs, TextSize};
use crate::workspace::{self, ServerSettingsShown};
use search::Searchable;
use tern_composer_view::text::t as composer_text;
use tern_connections_view::node_setting::NodeSetting;
use tern_devices_view::text::t as devices_text;
use tern_devices_view::xcode::XcodeCheck;
use tern_docker_view::cli_setting::DockerCliSetting;
use tern_docker_view::text::t as docker_text;
use tern_git_view::cli_setting::GitCliSetting;
use tern_git_view::text::t as git_text;
use tern_notifications_view::notify::{DesktopDelivery, NotificationPermission};
use tern_notifications_view::settings::Item as NotificationsItem;
use tern_notifications_view::text::t as notifications_text;
use tern_providers_view::host::{AccountsShown, ProvidersShown};
use tern_providers_view::provider_settings::{AccountPageChanged, ProvidersView};
use tern_providers_view::text::t as providers_text;
use tern_scheduled_view::scheduled_tasks::ScheduledTasksView;
use tern_scheduled_view::text::t as scheduled_text;
use tern_sidebar_view::settings::Item as SidebarItem;
use tern_sidebar_view::text::t as sidebar_text;
use tern_ui::look::{self, Lucide, choices};

/// The page's key context, where Esc goes back to the app.
pub const CONTEXT: &str = "Settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Chat,
    Sidebar,
    Files,
    Notifications,
    Devices,
    Integrations,
    SourceControl,
    NewThreads,
    LocalServer,
    Performance,
    ScheduledTasks,
    Providers,
    Skills,
    McpServers,
    Hooks,
    Ai,
    UsageLimits,
    Shortcuts,
    About,
}

/// One setting, or one row of the shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Theme,
    CustomThemes,
    Language,
    ChatWidth,
    ContinueMarkdownLists,
    ChatDiagrams,
    TextSize,
    /// The Sidebar section's settings, which `tern-sidebar-view` draws.
    Sidebar(SidebarItem),
    /// Which project the Pull Requests and Issues pages open on, which
    /// `tern-listings-view` draws, at the top of Source Control.
    ListingsOpenOn,
    OpenFiles,
    /// Where web links open, where the panel has a browser tab.
    OpenLinks,
    /// Whether a file edited in the panel saves on its own.
    AutoSave,
    /// The Notifications section's settings, which
    /// `tern-notifications-view` draws.
    Notifications(NotificationsItem),
    DeviceFrame,
    AutoFloat,
    Xcode,
    Suggestions,
    SkillsInSlashMenu,
    /// Whether agents may use the Mac app tab's window, on macOS.
    MacAppAgents,
    FollowUp,
    AutoResumeLimited,
    SnoozeLimited,
    /// The Git CLI path, which `tern-git-view` draws.
    GitCli,
    /// The Docker CLI path, which `tern-docker-view` draws.
    DockerCli,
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
    ClaudeSwitchMode,
    ClaudeReturnToHigher,
    ClaudeAccounts,
    /// The command at this index of [`crate::keymap::SHORTCUTS`].
    Shortcut(usize),
    /// tern's version and its update button, which `tern-updater-view`
    /// draws.
    Version,
}

impl Section {
    const ALL: [Section; 20] = [
        Section::Appearance,
        Section::Chat,
        Section::Sidebar,
        Section::Files,
        Section::Notifications,
        Section::Devices,
        Section::Integrations,
        Section::SourceControl,
        Section::NewThreads,
        Section::LocalServer,
        Section::Performance,
        Section::ScheduledTasks,
        Section::Providers,
        Section::Skills,
        Section::McpServers,
        Section::Hooks,
        Section::Ai,
        Section::UsageLimits,
        Section::Shortcuts,
        Section::About,
    ];

    fn title(self, cx: &App) -> &'static str {
        let t = t(cx);
        match self {
            Section::Appearance => t.section_appearance,
            Section::Chat => t.section_chat,
            Section::Sidebar => sidebar_text(cx).section_sidebar,
            Section::Files => t.section_files,
            Section::Notifications => notifications_text(cx).section_notifications,
            Section::Devices => devices_text(cx).section_devices,
            Section::Integrations => t.section_integrations,
            Section::SourceControl => source_control::text(cx).title,
            Section::NewThreads => new_thread_defaults::text(cx).title,
            Section::LocalServer => t.section_local_server,
            Section::Performance => t.section_performance,
            Section::ScheduledTasks => scheduled_text(cx).section,
            Section::Providers => providers_text(cx).providers.section,
            Section::Skills => custom_skills::text(cx).title,
            Section::McpServers => mcp_servers::text(cx).title,
            Section::Hooks => custom_hooks::text(cx).title,
            Section::Ai => t.section_ai,
            Section::UsageLimits => t.section_usage_limits,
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
            Section::Notifications => Lucide::Bell,
            Section::Devices => Lucide::Smartphone,
            Section::Integrations => Lucide::Container,
            Section::SourceControl => Lucide::GitBranch,
            Section::NewThreads => Lucide::SquarePen,
            Section::LocalServer => Lucide::Server,
            Section::Performance => Lucide::Gauge,
            Section::ScheduledTasks => Lucide::CalendarClock,
            Section::Providers => Lucide::Bot,
            Section::Skills => Lucide::BookOpen,
            Section::McpServers => Lucide::Plug,
            Section::Hooks => Lucide::Zap,
            Section::Ai => Lucide::Sparkles,
            Section::UsageLimits => Lucide::Gauge,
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
            Section::Notifications => notifications_text(cx).section_notifications_help,
            Section::Devices => devices_text(cx).section_devices_help,
            Section::Integrations => t.section_integrations_help,
            Section::SourceControl => t.section_source_control_help,
            Section::NewThreads => new_thread_defaults::text(cx).help,
            Section::LocalServer => t.section_local_server_help,
            Section::Performance => t.section_performance_help,
            Section::ScheduledTasks => scheduled_text(cx).section_help,
            Section::Providers => providers_text(cx).providers.section_help,
            Section::Skills => custom_skills::text(cx).help,
            Section::McpServers => mcp_servers::text(cx).help,
            Section::Hooks => custom_hooks::text(cx).help,
            Section::Ai => t.section_ai_help,
            Section::UsageLimits => t.section_usage_limits_help,
            Section::Shortcuts => t.section_shortcuts_help,
            Section::About => tern_updater_view::text::t(cx).section_help,
        }
    }

    fn items(self) -> Vec<Item> {
        match self {
            // The custom themes come last, so the editor opening among
            // them leaves the rows above where they are.
            Section::Appearance => vec![
                Item::Theme,
                Item::Language,
                Item::ChatWidth,
                Item::TextSize,
                Item::CustomThemes,
            ],
            Section::Chat => vec![Item::ContinueMarkdownLists, Item::ChatDiagrams],
            Section::Sidebar => SidebarItem::all().map(Item::Sidebar).collect(),
            Section::Files => {
                let mut items = vec![Item::OpenFiles];
                // Only a platform with a browser tab has a choice to make.
                if tern_preview_view::host::SUPPORTED {
                    items.push(Item::OpenLinks);
                }
                items.push(Item::AutoSave);
                items
            }
            Section::Notifications => NotificationsItem::ALL.map(Item::Notifications).to_vec(),
            Section::Devices => {
                let mut items = vec![Item::DeviceFrame, Item::AutoFloat];
                // Xcode, and the simulator frames tern reads from it, are
                // only on macOS.
                if cfg!(target_os = "macos") {
                    items.push(Item::Xcode);
                }
                items
            }
            Section::Integrations => vec![Item::GitCli, Item::DockerCli],
            // The app's own row over the server's settings, so it shows
            // without a server too.
            Section::SourceControl => vec![Item::ListingsOpenOn, Item::SourceControl],
            Section::NewThreads => vec![Item::NewThreads],
            Section::LocalServer => vec![Item::NodePath],
            Section::Performance => Vec::new(),
            Section::ScheduledTasks => vec![Item::ScheduledTasks],
            Section::Providers => vec![
                Item::Providers,
                Item::ClaudeAccounts,
                Item::AutoSwitchClaude,
                Item::ClaudeSwitchMode,
                Item::ClaudeReturnToHigher,
            ],
            Section::Skills => vec![Item::Skills],
            Section::McpServers => vec![Item::McpServers],
            Section::Hooks => vec![Item::Hooks],
            Section::Ai => {
                let mut items = vec![Item::Suggestions, Item::SkillsInSlashMenu, Item::FollowUp];
                if cfg!(target_os = "macos") {
                    items.push(Item::MacAppAgents);
                }
                items
            }
            Section::UsageLimits => {
                vec![Item::AutoResumeLimited, Item::SnoozeLimited]
            }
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
                Section::Notifications,
                Section::Devices,
                Section::Integrations,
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
                Section::Providers,
                Section::Skills,
                Section::McpServers,
                Section::Hooks,
                Section::Ai,
                Section::UsageLimits,
            ],
        ),
        (t.group_help, &[Section::Shortcuts, Section::About]),
    ]
}

/// Every section with the texts the settings search finds it and each of
/// its items by.
fn searchable<'a>(
    section_texts: impl Fn(Section) -> [&'a str; 2],
    item_texts: impl Fn(Item) -> Vec<&'a str>,
) -> Vec<Searchable<'a, Section, Item>> {
    Section::ALL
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
    let d = devices_text(cx);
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
        Item::ChatWidth => [
            t.setting_chat_width,
            t.setting_chat_width_help,
            t.setting_chat_width_keywords,
        ],
        Item::ContinueMarkdownLists => [
            t.setting_continue_markdown_lists,
            t.setting_continue_markdown_lists_help,
            t.setting_continue_markdown_lists_keywords,
        ],
        Item::ChatDiagrams => [
            t.setting_chat_diagrams,
            t.setting_chat_diagrams_help,
            t.setting_chat_diagrams_keywords,
        ],
        Item::TextSize => [
            t.setting_text_size,
            t.setting_text_size_help,
            t.setting_text_size_keywords,
        ],
        Item::Sidebar(item) => item.texts(cx),
        Item::ListingsOpenOn => tern_listings_view::settings::texts(cx),
        Item::OpenFiles => [
            t.setting_open_files,
            t.setting_open_files_help,
            t.setting_open_files_keywords,
        ],
        Item::OpenLinks => [
            t.setting_open_links,
            t.setting_open_links_help,
            t.setting_open_links_keywords,
        ],
        Item::AutoSave => [
            t.setting_auto_save,
            t.setting_auto_save_help,
            t.setting_auto_save_keywords,
        ],
        Item::Notifications(item) => item.texts(cx),
        Item::DeviceFrame => [
            d.setting_device_frame,
            d.setting_device_frame_help,
            d.setting_device_frame_keywords,
        ],
        Item::AutoFloat => [
            d.setting_auto_float,
            d.setting_auto_float_help,
            d.setting_auto_float_keywords,
        ],
        Item::Xcode => [
            d.setting_xcode,
            d.setting_xcode_help,
            d.setting_xcode_keywords,
        ],
        Item::MacAppAgents => [
            d.setting_mac_app_agents,
            d.setting_mac_app_agents_help,
            d.setting_mac_app_agents_keywords,
        ],
        Item::Suggestions => [
            composer_text(cx).setting_suggestions,
            composer_text(cx).setting_suggestions_help,
            composer_text(cx).setting_suggestions_keywords,
        ],
        Item::SkillsInSlashMenu => [
            composer_text(cx).setting_skills_in_slash_menu,
            composer_text(cx).setting_skills_in_slash_menu_help,
            composer_text(cx).setting_skills_in_slash_menu_keywords,
        ],
        Item::FollowUp => [
            composer_text(cx).setting_follow_up,
            composer_text(cx).setting_follow_up_help,
            composer_text(cx).setting_follow_up_keywords,
        ],
        Item::AutoResumeLimited => [
            t.setting_auto_resume_limited,
            t.setting_auto_resume_limited_help,
            t.setting_auto_resume_limited_keywords,
        ],
        Item::SnoozeLimited => [
            t.setting_snooze_limited,
            t.setting_snooze_limited_help,
            t.setting_snooze_limited_keywords,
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
        Item::ClaudeSwitchMode => [
            providers_text(cx).accounts.mode,
            providers_text(cx).accounts.mode_help,
            providers_text(cx).accounts.mode_keywords,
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
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    /// The Xcode path the user types, empty for automatic.
    xcode: Entity<InputState>,
    /// The section the user chose, shown while the search finds it.
    chosen: Section,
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
    source_control: Entity<tern_git_view::source_control::SourceControlView>,
    new_threads: Entity<tern_providers_view::new_thread_defaults::NewThreadsView>,
    themes: Entity<tern_themes_view::ThemesView>,
    /// Scrolls the shown section.
    scroll: ScrollHandle,
    /// Scrolls the account page independently of the provider list.
    provider_detail_scroll: ScrollHandle,
    /// Looks again now and then while the GitHub star card waits for this
    /// Mac's server.
    star_watch: Option<Task<()>>,
    performance: performance::Performance,
    _changes: [Subscription; 11],
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            // An Xcode chosen in the picker or the device panel shows here,
            // unless the user is typing one.
            let path = prefs::get(cx).xcode_path.unwrap_or_default();
            this.xcode.update(cx, |xcode, cx| {
                xcode.set_placeholder(devices_text(cx).xcode_automatic, window, cx);
                if !xcode.focus_handle(cx).is_focused(window) && xcode.value() != path {
                    xcode.set_value(path, window, cx);
                }
            });
            this.shortcuts
                .update(cx, |view, cx| view.relabel(window, cx));
            cx.notify();
        });
        let server = cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify());
        let usage_providers = cx.observe_global::<ProvidersShown>(|_, cx| cx.notify());
        let accounts = cx.observe_global::<AccountsShown>(|_, cx| cx.notify());
        github_star::init(cx);
        let star = cx.observe_global::<github_star::GithubStar>(|_, cx| cx.notify());
        // Whether macOS lets tern notify, which the user may have changed.
        tern_notifications_view::notify::refresh_permission(cx);
        let asking = cx.observe_global::<NotificationPermission>(|_, cx| cx.notify());
        let delivery = cx.observe_global::<DesktopDelivery>(|_, cx| cx.notify());
        let xcode = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(devices_text(cx).xcode_automatic)
                .default_value(prefs::get(cx).xcode_path.unwrap_or_default())
        });
        let editing = cx.subscribe(&xcode, |_, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let typed = input.read(cx).value().trim().to_owned();
                let path = (!typed.is_empty()).then_some(typed);
                if path != prefs::get(cx).xcode_path {
                    tern_devices_view::xcode::apply(path, cx);
                }
            }
        });
        let checked =
            cx.observe_global::<tern_devices_view::xcode::XcodeStatus>(|_, cx| cx.notify());
        tern_devices_view::xcode::refresh(cx);
        let docker_cli = cx.new(|cx| DockerCliSetting::new(window, cx));
        let node = cx.new(|cx| NodeSetting::new(window, cx));
        let focus_handle = cx.focus_handle();
        let shortcuts = shortcuts::view(focus_handle.clone(), window, cx);
        let git_cli = cx.new(|cx| GitCliSetting::new(window, cx));
        let scroll = ScrollHandle::new();
        let providers = cx.new(|cx| ProvidersView::new(window, cx));
        let account_page = cx.subscribe(&providers, |this, _, _: &AccountPageChanged, cx| {
            this.provider_detail_scroll
                .set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        Self {
            focus_handle,
            search,
            xcode,
            chosen: Section::Appearance,
            docker_cli,
            node,
            shortcuts,
            git_cli,
            scheduled: cx.new(ScheduledTasksView::new),
            providers,
            skills: custom_skills::view(cx),
            mcp_servers: mcp_servers::view(cx),
            hooks: custom_hooks::view(cx),
            source_control: source_control::view(window, cx),
            new_threads: new_thread_defaults::view(cx),
            themes: themes::view(cx),
            scroll,
            provider_detail_scroll: ScrollHandle::new(),
            star_watch: None,
            performance: Default::default(),
            _changes: [
                typing,
                prefs,
                server,
                editing,
                checked,
                asking,
                delivery,
                usage_providers,
                account_page,
                accounts,
                star,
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

    pub(crate) fn show_performance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_theme_editor(cx);
        self.reset_provider_detail(cx);
        self.cancel_recording(cx);
        self.chosen = Section::Performance;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// While the GitHub star card shows without this Mac's server, draws the
    /// page again every few seconds, so the card finds the server once it is
    /// connected: tern does not tell the page when another server's
    /// connection changes.
    fn watch_for_local_server(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if !waiting {
            self.star_watch = None;
        } else if self.star_watch.is_none() {
            self.star_watch = Some(cx.spawn(async |page, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(5))
                        .await;
                    if page.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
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

    /// Puts the cursor in the settings search with its text selected, as
    /// Cmd-F does on the page. The shortcuts' own search keeps it while it
    /// has it.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                        h_flex()
                            .id(section.title(cx))
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .text_sm()
                            .cursor_pointer()
                            .map(|this| {
                                if current {
                                    this.font_medium()
                                } else {
                                    this.text_color(theme.sidebar_foreground.opacity(0.6))
                                }
                            })
                            // The thread sidebar's row.
                            .map(|this| {
                                let hover = theme.sidebar_foreground;
                                look::picked_with_hover(
                                    this,
                                    current,
                                    move |style| style.text_color(hover),
                                    cx,
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if section != Section::Appearance {
                                    this.dismiss_theme_editor(cx);
                                }
                                this.reset_provider_detail(cx);
                                this.chosen = section;
                                this.new_threads
                                    .update(cx, |view, cx| view.set_project(None, cx));
                                this.cancel_recording(cx);
                                cx.notify();
                            }))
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
                    .child(look::search_input(&self.search, cx)),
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
            Item::CustomThemes => return self.render_custom_themes(label, help, cx),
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
            Item::ChatWidth => choices(
                "chat-width",
                ChatWidth::ALL.map(|width| {
                    let label = match width {
                        ChatWidth::Comfortable => t.chat_width_comfortable,
                        ChatWidth::Wide => t.chat_width_wide,
                        ChatWidth::Full => t.chat_width_full,
                    };
                    (width, label)
                }),
                prefs.chat_width,
                prefs::set_chat_width,
                cx,
            ),
            Item::ContinueMarkdownLists => Switch::new("continue-markdown-lists")
                .checked(prefs.continue_markdown_lists)
                .on_change(|on, _, cx| prefs::set_continue_markdown_lists(*on, cx))
                .into_any_element(),
            Item::ChatDiagrams => Switch::new("chat-mermaid-diagrams")
                .checked(prefs.chat_diagrams)
                .on_change(|on, _, cx| prefs::set_chat_diagrams(*on, cx))
                .into_any_element(),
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
            Item::OpenFiles => look::picker(
                "open-files",
                vec![
                    (OpenWith::Tern, t.open_in_tern.into()),
                    (OpenWith::DefaultApp, t.open_with_their_app.into()),
                    (OpenWith::Finder, t.open_in_finder.into()),
                    (OpenWith::Browser, t.open_in_browser.into()),
                ],
                prefs.open_files_with,
                |choice, cx| {
                    prefs::set_open_files_with(choice, cx);
                    crate::set_menus(cx);
                },
            ),
            Item::AutoSave => Switch::new("auto-save")
                .checked(prefs.auto_save)
                .on_change(|on, _, cx| {
                    prefs::set_auto_save(*on, cx);
                    crate::workspace::auto_save_changed(cx);
                })
                .into_any_element(),
            Item::OpenLinks => look::picker(
                "open-links",
                vec![
                    (OpenLinksWith::Tern, t.open_in_tern.into()),
                    (OpenLinksWith::Browser, t.open_in_default_browser.into()),
                ],
                prefs.open_links_with,
                |choice, cx| {
                    prefs::set_open_links_with(choice, cx);
                    crate::set_menus(cx);
                },
            ),
            // The frame comes from Xcode, so it waits for one with frames.
            Item::DeviceFrame => Switch::new("device-frame")
                .checked(prefs.device_frame)
                .disabled(!matches!(
                    cx.try_global::<tern_devices_view::xcode::XcodeStatus>(),
                    Some(tern_devices_view::xcode::XcodeStatus(Some(
                        XcodeCheck::Found { .. }
                    )))
                ))
                .on_change(|on, _, cx| prefs::set_device_frame(*on, cx))
                .into_any_element(),
            Item::AutoFloat => Switch::new("auto-float")
                .checked(prefs.auto_float)
                .on_change(|on, _, cx| prefs::set_auto_float(*on, cx))
                .into_any_element(),
            Item::Xcode => return self.render_xcode(label, help, cx),
            Item::Notifications(item) => return tern_notifications_view::settings::row(item, cx),
            Item::Suggestions => {
                // Unknown until the server sends its settings.
                let on = cx
                    .try_global::<ServerSettingsShown>()
                    .and_then(|shown| shown.0.as_ref())
                    .map(|settings| settings.prompt_suggestions_enabled);
                let help = if on.is_some() {
                    help
                } else {
                    composer_text(cx).setting_suggestions_unknown
                };
                return row(
                    label,
                    Some(help),
                    Switch::new("suggestions")
                        .checked(on == Some(true))
                        .disabled(on.is_none())
                        // The switch shows the change once the server confirms it.
                        .on_change(|on, _, cx| workspace::set_suggestions(*on, cx))
                        .into_any_element(),
                    cx,
                );
            }
            Item::MacAppAgents => {
                // It is this Mac's server's setting, which the server on screen shows only
                // when it is that one, and unknown until it sends its settings.
                let local = workspace::on_local_server(cx);
                let on = cx
                    .try_global::<ServerSettingsShown>()
                    .and_then(|shown| shown.0.as_ref())
                    .filter(|_| local)
                    .map(|settings| settings.enable_agent_mac_app_access);
                let help = if !local {
                    devices_text(cx).setting_mac_app_agents_elsewhere
                } else if on.is_some() {
                    help
                } else {
                    t.setting_server_unknown
                };
                return row(
                    label,
                    Some(help),
                    Switch::new("mac-app-agents")
                        .checked(on == Some(true))
                        .disabled(on.is_none())
                        // The switch shows the change once the server confirms it.
                        .on_change(|on, _, cx| {
                            workspace::update_server_settings(
                                SettingsPatch {
                                    enable_agent_mac_app_access: Some(*on),
                                    ..SettingsPatch::default()
                                },
                                cx,
                            )
                        })
                        .into_any_element(),
                    cx,
                );
            }
            Item::SkillsInSlashMenu => Switch::new("skills-in-slash-menu")
                .checked(prefs.skills_in_slash_menu)
                .on_change(|on, _, cx| prefs::set_skills_in_slash_menu(*on, cx))
                .into_any_element(),
            Item::FollowUp => choices(
                "follow-up",
                FollowUp::ALL.map(|choice| {
                    let label = match choice {
                        FollowUp::Queue => composer_text(cx).follow_up_queue,
                        FollowUp::Steer => composer_text(cx).follow_up_steer,
                    };
                    (choice, label)
                }),
                prefs.follow_up,
                prefs::set_follow_up,
                cx,
            ),
            Item::AutoResumeLimited | Item::SnoozeLimited => {
                // Unknown until the server sends its settings.
                let settings = cx
                    .try_global::<ServerSettingsShown>()
                    .and_then(|shown| shown.0.as_ref());
                let on = settings.map(|settings| match item {
                    Item::AutoResumeLimited => settings.auto_resume_limited_threads,
                    _ => settings.snooze_limited_threads,
                });
                let help = if on.is_some() {
                    help
                } else {
                    t.setting_server_unknown
                };
                let id = if item == Item::AutoResumeLimited {
                    "auto-resume-limited"
                } else {
                    "snooze-limited"
                };
                return row(
                    label,
                    Some(help),
                    Switch::new(id)
                        .checked(on == Some(true))
                        .disabled(on.is_none())
                        // The switch shows the change once the server confirms it.
                        .on_change(move |on, _, cx| {
                            let patch = if item == Item::AutoResumeLimited {
                                SettingsPatch {
                                    auto_resume_limited_threads: Some(*on),
                                    ..SettingsPatch::default()
                                }
                            } else {
                                SettingsPatch {
                                    snooze_limited_threads: Some(*on),
                                    ..SettingsPatch::default()
                                }
                            };
                            workspace::update_server_settings(patch, cx)
                        })
                        .into_any_element(),
                    cx,
                );
            }
            Item::GitCli => return self.git_cli.clone().into_any_element(),
            Item::DockerCli => return self.docker_cli.clone().into_any_element(),
            Item::NodePath => return self.node.clone().into_any_element(),
            // Where the update stands changes under it, so its help is
            // written as it draws.
            Item::Version => {
                let phase = crate::updater::phase(cx);
                let help = tern_updater_view::version_help(phase, cx);
                let button = tern_updater_view::version_button(phase, cx)
                    .on_click(|_, window, cx| crate::updater::act(window, cx));
                return tern_ui::look::setting_row_titled(
                    tern_updater_view::version_title(crate::updater::running(), cx),
                    Some(StyledText::new(help)),
                    button.into_any_element(),
                    cx,
                );
            }
            // The sections draw these themselves.
            Item::Shortcut(_)
            | Item::ScheduledTasks
            | Item::Providers
            | Item::Skills
            | Item::McpServers
            | Item::Hooks
            | Item::SourceControl
            | Item::NewThreads
            | Item::AutoSwitchClaude
            | Item::ClaudeSwitchMode
            | Item::ClaudeReturnToHigher
            | Item::ClaudeAccounts => {
                return div().into_any_element();
            }
        };
        if let Some(help) = follow_up_help(item, help, cx) {
            // The shortcut can contain a literal backtick.
            return tern_ui::look::setting_row(label, Some(StyledText::new(help)), control, cx);
        }
        row(label, Some(help), control, cx)
    }

    /// The custom themes under a heading as a row's, with the library or
    /// the editor below it and the row's line under them.
    fn render_custom_themes(
        &self,
        label: &'static str,
        help: &'static str,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .pt_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .min_h(px(ROW_HEIGHT - 16.))
                    .justify_center()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(help),
                    ),
            )
            .child(self.themes.clone())
            .into_any_element()
    }

    /// The Xcode path, as the device views draw it.
    fn render_xcode(&self, label: &'static str, help: &'static str, cx: &App) -> AnyElement {
        tern_devices_view::xcode::setting(&self.xcode, label, help, cx)
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let query = self.search.read(cx).value().to_string();
        let shortcuts = self.shortcuts.read(cx).rows(cx);
        let searchable = searchable(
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
        let shown = search::shown(self.chosen, &found);
        self.follow_performance(shown == Some(Section::Performance), cx);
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
                    vec![self.performance.render(cx)]
                } else if section == Section::SourceControl {
                    // The pages' row as the search finds it, then the
                    // server's settings, which draw their own rows.
                    let mut body: Vec<AnyElement> = items
                        .iter()
                        .filter(|item| **item == Item::ListingsOpenOn)
                        .map(|item| self.render_item(*item, cx))
                        .collect();
                    if items.contains(&Item::SourceControl) {
                        body.push(self.source_control.clone().into_any_element());
                    }
                    body
                } else if section == Section::NewThreads {
                    vec![self.new_threads.clone().into_any_element()]
                } else if section == Section::Providers {
                    vec![self.providers.clone().into_any_element()]
                } else if section == Section::Skills {
                    vec![self.skills.clone().into_any_element()]
                } else if section == Section::McpServers {
                    vec![self.mcp_servers.clone().into_any_element()]
                } else if section == Section::Hooks {
                    vec![self.hooks.clone().into_any_element()]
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
                self.watch_for_local_server(
                    show_star_prompt && workspace::local_backend(cx).is_none(),
                    cx,
                );
                let star_card = show_star_prompt.then(|| github_star::card(cx));
                let theme = cx.theme();
                (
                    Some(title),
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .px_8()
                        .pt_6()
                        .pb_24()
                        // The section's title and what it holds, as Orca
                        // heads a group of settings.
                        .when(!provider_detail, |this| {
                            this.child(
                                v_flex()
                                    .gap_1()
                                    .pb_2()
                                    .child(div().text_sm().font_semibold().child(title))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(help),
                                    ),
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

/// The widest the settings column gets, as Orca's `max-w-[784px]`.
const CONTENT_WIDTH: f32 = 784.;

/// The height of the page's title row and of the Back row beside it, as
/// Orca's `h-12`.
const HEADER_HEIGHT: f32 = 48.;

/// The least height of a setting with what it does under its label, so
/// rows keep one height whichever control they hold.
const ROW_HEIGHT: f32 = tern_ui::look::SETTING_ROW_HEIGHT;

/// One setting: its label and what it does, with its control on the right.
fn row(
    label: &'static str,
    help: Option<&'static str>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    tern_ui::look::setting_row(
        label,
        help.map(|help| tern_ui::look::with_code(help, cx)),
        control,
        cx,
    )
}

fn follow_up_help(item: Item, help: &str, cx: &App) -> Option<String> {
    if item != Item::FollowUp {
        return None;
    }
    let shortcut = crate::keymap::symbols_for("composer.sendAlternate", cx)?;
    let shortcut_help = (composer_text(cx).setting_follow_up_shortcut_help)(&shortcut);
    Some(format!("{help} {shortcut_help}"))
}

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
        Item, KeyDownEvent, Keystroke, Modifiers, Section, groups, is_search_slash, search,
        searchable, themes,
    };
    use crate::l10n;
    use gpui_kit::TestAppContext;

    #[test]
    fn xcode_is_a_device_setting_only_on_macos() {
        let holding: Vec<Section> = Section::ALL
            .into_iter()
            .filter(|section| section.items().contains(&Item::Xcode))
            .collect();
        let expected = if cfg!(target_os = "macos") {
            vec![Section::Devices]
        } else {
            Vec::new()
        };
        assert_eq!(holding, expected);
        // The search finds the setting only where the section lists it.
        let sections = searchable(
            |_| ["", ""],
            |item| match item {
                Item::Xcode => vec!["Xcode"],
                _ => Vec::new(),
            },
        );
        let found = search::find("xcode", &sections);
        let expected = if cfg!(target_os = "macos") {
            vec![(Section::Devices, vec![Item::Xcode])]
        } else {
            Vec::new()
        };
        assert_eq!(found, expected);
        // The other device settings stay on every platform.
        assert_eq!(
            Section::Devices.items()[..2],
            [Item::DeviceFrame, Item::AutoFloat]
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
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| {
                                *section == Section::Chat
                                    && items.contains(&Item::ContinueMarkdownLists)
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
                    |section| [section.title(cx), section.help(cx)],
                    |item| super::item_texts(item, cx).to_vec(),
                );
                for query in queries {
                    assert!(
                        search::find(query, &sections)
                            .iter()
                            .any(|(section, items)| {
                                *section == Section::Chat && items.contains(&Item::ChatDiagrams)
                            }),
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
        let (modifier, default, other) = if cfg!(target_os = "linux") {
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
                let [_, help, _] = super::item_texts(Item::FollowUp, cx);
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
                    let rendered = super::follow_up_help(Item::FollowUp, help, cx);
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
