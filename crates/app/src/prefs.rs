//! The user's settings for this Mac, kept between launches.
//!
//! They live in `settings.json` in tern's folder (`tern_core::dirs`), beside
//! the saved server.

pub mod themes;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, Global, Window, px};
use serde_json::json;
use tern_composer::dispatch::FollowUp;
use tern_conversation::file_links::{OpenHtmlWith, OpenWith};
use tern_conversation::mcp::MutedNotices;
use tern_conversation::width::ChatWidth;
use tern_core::dirs;
use tern_core::panel::{ToolLayout, ToolTab};
use tern_explorer::kept::Kept;
use tern_l10n::Locale;
use tern_listings::opening::OpenOn;
use tern_notifications::mode::NotificationMode;
use tern_panel_view::placement::PanelLayouts;
use tern_panel_view::placement::sizes::{PanelSizes, SizedBy};
use tern_preview::links::OpenLinksWith;
use tern_protocol::device::DeviceKeyboard;
use tern_protocol::limits::HIDDEN_TAB_MINUTES;
use tern_protocol::shell::ModelSelection;
use tern_protocol::thread::McpStartupFailure;
use tern_providers::accounts::order::DisplayOrders;
use tern_providers::model_options::RememberedOptions;
use tern_providers::usage_limits::ProviderChoices;
use tern_shortcuts_view::keybindings::Overrides;
use tern_sidebar::groups::key_of_folder;
use tern_sidebar::{SidebarSettings, width};
use tern_thread_panel::sections::SectionChoices;
use tern_ui::text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    /// The order of cards on each server's provider detail pages.
    pub account_display_orders: Arc<DisplayOrders>,
    /// Where files named in the conversation open.
    pub open_files_with: OpenWith,
    /// Where HTML files named in the conversation open.
    pub open_html_files_with: OpenHtmlWith,
    /// Where web links in the conversation open.
    pub open_links_with: OpenLinksWith,
    /// After how many minutes a browser tab that does not show is unloaded,
    /// `None` for never.
    pub unload_hidden_tabs_after: Option<u32>,
    /// Which project the Pull Requests and Issues pages open on.
    pub listings_open_on: OpenOn,
    /// Light or dark.
    pub appearance: Appearance,
    /// Saved custom palettes and the choice for each appearance.
    pub themes: Arc<themes::Library>,
    /// The language tern's own text is in.
    pub language: Language,
    /// How tern says a thread finished or needs the user: a macOS
    /// notification, a sound, both or neither.
    pub notification_mode: NotificationMode,
    pub in_app_notifications: bool,
    /// How wide the conversation and the composer grow.
    pub chat_width: ChatWidth,
    /// Show shortcuts to questions when the left margin has room.
    pub show_message_rail: bool,
    /// Whether a newline in the composer continues a Markdown list.
    pub continue_markdown_lists: bool,
    /// Whether a ```mermaid code block in a message shows as its diagram
    /// until the user switches that block to its code.
    pub chat_diagrams: bool,
    /// The size of tern's text, which everything measured in rems follows.
    pub text_size: TextSize,
    /// How the tool panel and terminal drawer are laid out.
    pub panels: PanelLayouts,
    /// The sizes the user gave the tool panel beside single threads and
    /// pages. It has its default size beside the others.
    pub panel_sizes: PanelSizes,
    /// Which of the panel's tools the user hid.
    pub panel_tools: ToolLayout,
    /// Whether the thread panel stays beside the conversation, where there
    /// is room, instead of opening as a popover.
    pub thread_panel_pinned: bool,
    /// The thread panel's sections the user showed, hid or folded.
    pub thread_sections: SectionChoices,
    /// The providers the user chose to show or hide in the thread panel's
    /// limits, and the order they keep there.
    pub usage_providers: ProviderChoices,
    /// Whether tern switches to another Claude account on its own when the
    /// one signed in hits a usage limit.
    pub auto_switch_claude: bool,
    /// Whether tern goes back to the first Claude account in the user's
    /// order once its limit resets.
    pub claude_return_to_higher: bool,
    /// What the sidebar shows and in what order.
    pub sidebar: SidebarSettings,
    /// The keys of the sidebar's project groups the user folded.
    pub collapsed_groups: BTreeSet<String>,
    /// How wide the sidebar is, in whole pixels.
    pub sidebar_width: u16,
    /// Whether the device panel draws the device's frame around its screen.
    pub device_frame: bool,
    /// The keyboard an iOS simulator starts with, as the panel first shows it.
    pub simulator_keyboard: DeviceKeyboard,
    /// Whether a device floats over the conversation on its own: when the
    /// thread opens one, and when its tab closes while it is live.
    pub auto_float: bool,
    /// Whether the composer's `/` menu lists skills too. `$` always does.
    pub skills_in_slash_menu: bool,
    /// What a message sent while a run goes does: steer it or wait for it.
    pub follow_up: FollowUp,
    /// The Xcode app the user chose to read simulator art from; `None` finds
    /// it as `xcrun` does.
    pub xcode_path: Option<String>,
    /// The `docker` CLI the user pointed tern at, tried before tern looks
    /// for one itself.
    pub docker_cli: Option<String>,
    /// The `git` CLI the user pointed tern at, tried before tern looks for
    /// one itself.
    pub git_cli: Option<String>,
    /// The port this Mac's server was saved under by an earlier tern, which
    /// still names it in the sidebar (`docs/server.md`).
    pub local_port: Option<u16>,
    /// The Node the user pointed tern at for its server, tried before tern
    /// looks for one itself.
    pub node_path: Option<String>,
    /// The origins of this Mac's server the user removed from tern, which
    /// tern does not add again on its own.
    pub dismissed_local: BTreeSet<String>,
    /// The MCP servers whose startup notices the user hid, each for one kind
    /// of failure.
    pub muted_mcp_notices: MutedNotices,
    /// The keyboard shortcuts the user changed from tern's defaults.
    pub keybindings: Overrides,
    /// The options, such as reasoning effort and fast mode, the user last
    /// chose for each model, which picking it again brings back.
    pub model_options: RememberedOptions,
    /// What the Files tab keeps: the folders each tree had open, and the
    /// tree beside a file.
    pub files: Kept,
    /// Whether a markdown file opens rendered rather than as its code.
    pub render_markdown: bool,
    /// Whether a file edited in the panel is saved on its own once the user
    /// pauses, or only when the user saves it. Upstream has no such
    /// setting (`docs/ui.md`).
    pub auto_save: bool,
    /// Whether a minimap shows beside the code of a file in the panel. Upstream
    /// has none (`docs/ui.md`).
    pub minimap: bool,
    /// The editor the user last chose to open files in, which a click opens
    /// while the server has it (upstream's `t3code:last-editor`).
    pub last_editor: Option<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            open_files_with: OpenWith::default(),
            open_html_files_with: OpenHtmlWith::default(),
            open_links_with: OpenLinksWith::default(),
            unload_hidden_tabs_after: Some(HIDDEN_TAB_MINUTES.default),
            listings_open_on: OpenOn::default(),
            appearance: Appearance::default(),
            themes: Arc::default(),
            language: Language::default(),
            // macOS still asks the user before the first one shows.
            notification_mode: NotificationMode::default(),
            in_app_notifications: false,
            chat_width: ChatWidth::default(),
            show_message_rail: true,
            continue_markdown_lists: true,
            chat_diagrams: true,
            text_size: TextSize::default(),
            panels: PanelLayouts::default(),
            panel_sizes: PanelSizes::default(),
            panel_tools: ToolLayout::default(),
            thread_panel_pinned: false,
            thread_sections: SectionChoices::default(),
            account_display_orders: Arc::default(),
            usage_providers: ProviderChoices::default(),
            auto_switch_claude: false,
            claude_return_to_higher: false,
            sidebar: SidebarSettings::default(),
            collapsed_groups: BTreeSet::new(),
            sidebar_width: width::DEFAULT as u16,
            device_frame: true,
            simulator_keyboard: DeviceKeyboard::Hardware,
            auto_float: true,
            skills_in_slash_menu: true,
            follow_up: FollowUp::default(),
            xcode_path: None,
            docker_cli: None,
            git_cli: None,
            local_port: None,
            node_path: None,
            dismissed_local: BTreeSet::new(),
            muted_mcp_notices: MutedNotices::default(),
            keybindings: Overrides::default(),
            model_options: RememberedOptions::default(),
            files: Kept::default(),
            render_markdown: false,
            auto_save: true,
            minimap: true,
            last_editor: None,
        }
    }
}

/// The size of tern's text in pixels, which is also the size of a rem.
/// Upstream's interface font size takes the same range and default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSize(u8);

impl TextSize {
    pub const MIN: u8 = 12;
    pub const MAX: u8 = 20;
    pub const DEFAULT: TextSize = TextSize(16);

    /// Every size there is to choose, smallest first.
    pub fn all() -> impl Iterator<Item = TextSize> {
        (Self::MIN..=Self::MAX).map(TextSize)
    }

    /// The size of `pixels`, if it is a size there is to choose.
    pub fn new(pixels: u64) -> Option<Self> {
        let pixels = u8::try_from(pixels).ok()?;
        (Self::MIN..=Self::MAX)
            .contains(&pixels)
            .then_some(TextSize(pixels))
    }

    /// The size in whole pixels.
    pub fn get(self) -> u8 {
        self.0
    }

    pub fn pixels(self) -> f32 {
        f32::from(self.0)
    }
}

impl Default for TextSize {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The language tern's own text is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Language {
    /// The first language macOS prefers that tern speaks, else English.
    #[default]
    System,
    English,
    Korean,
}

impl Language {
    fn key(self) -> &'static str {
        match self {
            Language::System => "system",
            Language::English => "en",
            Language::Korean => "ko",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Language::System, Language::English, Language::Korean]
            .into_iter()
            .find(|language| language.key() == key)
    }

    /// The locale this choice fixes, or `None` to follow macOS.
    fn locale(self) -> Option<Locale> {
        match self {
            Language::System => None,
            Language::English => Some(Locale::English),
            Language::Korean => Some(Locale::Korean),
        }
    }
}

/// Whether tern is drawn light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    /// As macOS is set, following it when it changes.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn key(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Appearance::System, Appearance::Light, Appearance::Dark]
            .into_iter()
            .find(|appearance| appearance.key() == key)
    }
}

impl Global for Prefs {}

fn path() -> Option<PathBuf> {
    Some(dirs::config()?.join("settings.json"))
}

pub fn load() -> Prefs {
    path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map_or_else(Prefs::default, |text| parse(&text))
}

/// The settings `text` holds. A setting that is missing, or holds a value
/// tern does not know, such as one a later version wrote, takes its default.
fn parse(text: &str) -> Prefs {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Prefs::default();
    };
    let key = |name: &str| value.get(name).and_then(serde_json::Value::as_str);
    let open_files_with = key("openFilesWith")
        .and_then(OpenWith::from_key)
        .unwrap_or_default();
    Prefs {
        account_display_orders: Arc::new(
            serde_json::from_value(value["accountDisplayOrders"].clone()).unwrap_or_default(),
        ),
        open_files_with,
        // Before it had a setting of its own, an HTML file opened as any other.
        open_html_files_with: key("openHtmlFilesWith")
            .and_then(OpenHtmlWith::from_key)
            .unwrap_or_else(|| OpenHtmlWith::carried_from(open_files_with)),
        open_links_with: key("openLinksWith")
            .and_then(OpenLinksWith::from_key)
            .unwrap_or_default(),
        unload_hidden_tabs_after: match value.get("unloadHiddenTabsAfterMinutes") {
            Some(serde_json::Value::Null) => None,
            written => {
                let minutes = written.and_then(serde_json::Value::as_f64);
                Some(HIDDEN_TAB_MINUTES.nearest(minutes))
            }
        },
        listings_open_on: key("listingsOpenOn")
            .and_then(OpenOn::from_key)
            .unwrap_or_default(),
        appearance: key("appearance")
            .and_then(Appearance::from_key)
            .unwrap_or_default(),
        themes: Arc::new(themes::Library::from_json(&value["themes"])),
        language: key("language")
            .and_then(Language::from_key)
            .unwrap_or_default(),
        // Before modes, a switch turned notifications on or off.
        notification_mode: key("notificationMode")
            .and_then(NotificationMode::from_key)
            .or_else(|| {
                value
                    .get("notifications")
                    .and_then(serde_json::Value::as_bool)
                    .map(NotificationMode::from_switch)
            })
            .unwrap_or_default(),
        in_app_notifications: value["inAppNotificationsEnabled"]
            .as_bool()
            .unwrap_or_default(),
        chat_width: key("chatWidth")
            .and_then(ChatWidth::from_key)
            .unwrap_or_default(),
        show_message_rail: value["showMessageRail"].as_bool().unwrap_or(true),
        continue_markdown_lists: value
            .get("continueMarkdownLists")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        chat_diagrams: value
            .get("chatMermaidDiagrams")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        text_size: value
            .get("textSize")
            .and_then(serde_json::Value::as_u64)
            .and_then(TextSize::new)
            .unwrap_or_default(),
        panels: PanelLayouts::read(&value),
        panel_sizes: PanelSizes::read(value.get("panelSizes")),
        panel_tools: ToolLayout::from_keys(strings(value.get("panelToolsHidden"))),
        thread_panel_pinned: value
            .get("threadPanelPinned")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        thread_sections: SectionChoices::from_keys(
            strings(value.get("threadPanelShown")),
            strings(value.get("threadPanelHidden")),
            strings(value.get("threadPanelFolded")),
        ),
        auto_switch_claude: value
            .get("autoSwitchClaudeAccount")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        // Named when tern went back only to the first account; kept so the
        // setting carries over.
        claude_return_to_higher: value
            .get("claudeReturnToFirst")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        usage_providers: ProviderChoices::from_keys(
            strings(value.get("usageProvidersShown")),
            strings(value.get("usageProvidersHidden")),
            strings(value.get("usageProviderOrder")),
        ),
        sidebar: value
            .as_object()
            .map(SidebarSettings::read)
            .unwrap_or_default(),
        collapsed_groups: strings(value.get("sidebarCollapsedGroups"))
            .map(str::to_owned)
            .collect(),
        sidebar_width: width::restored(
            value
                .get("sidebarWidth")
                .and_then(serde_json::Value::as_f64)
                .map(|width| width as f32),
        ) as u16,
        device_frame: value
            .get("deviceFrame")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        simulator_keyboard: serde_json::from_value(value["simulatorKeyboard"].clone())
            .unwrap_or(DeviceKeyboard::Hardware),
        auto_float: value
            .get("autoShowFloatingPreview")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        skills_in_slash_menu: value
            .get("showSkillsInSlashMenu")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        follow_up: key("followUpBehavior")
            .and_then(FollowUp::from_key)
            .unwrap_or_default(),
        xcode_path: key("xcodePath")
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
        docker_cli: key("dockerCliPath")
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
        git_cli: key("gitCliPath")
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
        local_port: value
            .get("localServerPort")
            .and_then(serde_json::Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port != 0),
        node_path: key("nodePath")
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
        dismissed_local: strings(value.get("localServersDismissed"))
            .map(str::to_owned)
            .collect(),
        muted_mcp_notices: MutedNotices::read(value.get("mutedMcpNotices")),
        keybindings: Overrides::read(value.get("keybindings"), crate::keymap::commands()),
        model_options: RememberedOptions::read(value.get("modelOptionsByModel")),
        files: Kept::read(value.get("filesExplorer")),
        render_markdown: value
            .get("renderMarkdown")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        auto_save: value
            .get("autoSave")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        minimap: value
            .get("minimap")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        last_editor: key("lastEditor")
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
    }
}

/// The strings in `value`, when it is a list.
fn strings(value: Option<&serde_json::Value>) -> impl Iterator<Item = &str> {
    value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
}

/// The file `prefs` is saved as. It holds only the settings tern has, so one
/// an earlier version left there goes at the next save.
fn written(prefs: &Prefs) -> String {
    let mut object = serde_json::Map::new();
    let fields = [
        ("accountDisplayOrders", json!(*prefs.account_display_orders)),
        ("openFilesWith", json!(prefs.open_files_with.key())),
        ("openHtmlFilesWith", json!(prefs.open_html_files_with.key())),
        ("openLinksWith", json!(prefs.open_links_with.key())),
        (
            "unloadHiddenTabsAfterMinutes",
            json!(prefs.unload_hidden_tabs_after),
        ),
        ("listingsOpenOn", json!(prefs.listings_open_on.key())),
        ("appearance", json!(prefs.appearance.key())),
        ("themes", prefs.themes.to_json()),
        ("language", json!(prefs.language.key())),
        ("notificationMode", json!(prefs.notification_mode.key())),
        (
            "inAppNotificationsEnabled",
            json!(prefs.in_app_notifications),
        ),
        ("chatWidth", json!(prefs.chat_width.key())),
        ("showMessageRail", json!(prefs.show_message_rail)),
        (
            "continueMarkdownLists",
            json!(prefs.continue_markdown_lists),
        ),
        ("chatMermaidDiagrams", json!(prefs.chat_diagrams)),
        ("textSize", json!(prefs.text_size.get())),
        (
            "panelToolsHidden",
            json!(
                prefs
                    .panel_tools
                    .hidden()
                    .map(ToolTab::key)
                    .collect::<Vec<_>>()
            ),
        ),
        ("threadPanelPinned", json!(prefs.thread_panel_pinned)),
        (
            "threadPanelShown",
            json!(prefs.thread_sections.shown().collect::<Vec<_>>()),
        ),
        (
            "threadPanelHidden",
            json!(prefs.thread_sections.hidden().collect::<Vec<_>>()),
        ),
        (
            "threadPanelFolded",
            json!(prefs.thread_sections.folded().collect::<Vec<_>>()),
        ),
        ("autoSwitchClaudeAccount", json!(prefs.auto_switch_claude)),
        ("claudeReturnToFirst", json!(prefs.claude_return_to_higher)),
        ("usageProvidersShown", json!(prefs.usage_providers.shown())),
        (
            "usageProvidersHidden",
            json!(prefs.usage_providers.hidden()),
        ),
        ("usageProviderOrder", json!(prefs.usage_providers.order())),
        ("deviceFrame", json!(prefs.device_frame)),
        ("simulatorKeyboard", json!(prefs.simulator_keyboard)),
        ("autoShowFloatingPreview", json!(prefs.auto_float)),
        ("showSkillsInSlashMenu", json!(prefs.skills_in_slash_menu)),
        ("renderMarkdown", json!(prefs.render_markdown)),
        ("autoSave", json!(prefs.auto_save)),
        ("minimap", json!(prefs.minimap)),
        ("lastEditor", json!(prefs.last_editor)),
        ("followUpBehavior", json!(prefs.follow_up.key())),
        ("dockerCliPath", json!(prefs.docker_cli)),
        ("gitCliPath", json!(prefs.git_cli)),
        ("localServerPort", json!(prefs.local_port)),
        ("nodePath", json!(prefs.node_path)),
        ("localServersDismissed", json!(prefs.dismissed_local)),
        ("mutedMcpNotices", prefs.muted_mcp_notices.write()),
    ];
    for (name, value) in fields {
        object.insert(name.to_owned(), value);
    }
    prefs.panels.write(&mut object);
    // Left out until the user resizes the panel somewhere.
    if !prefs.panel_sizes.is_empty() {
        object.insert("panelSizes".to_owned(), prefs.panel_sizes.write());
    }
    prefs.sidebar.write(&mut object);
    object.insert(
        "sidebarCollapsedGroups".to_owned(),
        json!(prefs.collapsed_groups),
    );
    if let Some(width) = width::stored(f32::from(prefs.sidebar_width)) {
        object.insert("sidebarWidth".to_owned(), json!(width));
    }
    if let Some(path) = &prefs.xcode_path {
        object.insert("xcodePath".to_owned(), json!(path));
    }
    if !prefs.model_options.is_empty() {
        object.insert(
            "modelOptionsByModel".to_owned(),
            prefs.model_options.write(),
        );
    }
    object.insert("filesExplorer".to_owned(), prefs.files.write());
    // Left out while every shortcut is tern's default.
    if !prefs.keybindings.is_empty() {
        object.insert("keybindings".to_owned(), prefs.keybindings.write());
    }
    serde_json::Value::Object(object).to_string()
}

fn save(prefs: &Prefs) -> io::Result<()> {
    let path = path().ok_or_else(|| io::Error::other(dirs::UNKNOWN))?;
    save_at(&path, prefs)
}

fn save_at(path: &std::path::Path, prefs: &Prefs) -> io::Result<()> {
    // Replace a symlink's target atomically while keeping the link itself.
    let target = match path.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => Some(path.canonicalize()?),
        Ok(_) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let path = target.as_deref().unwrap_or(path);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Settings directory is missing"))?;
    fs::create_dir_all(dir)?;
    // A file that cannot be read was not loaded either, so it is left alone
    // instead of being replaced with the defaults.
    match fs::read_to_string(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(written(prefs).as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn get(cx: &App) -> Prefs {
    cx.try_global::<Prefs>().cloned().unwrap_or_default()
}

/// Sets where files open, and keeps it for the next launch.
pub fn set_open_files_with(choice: OpenWith, cx: &mut App) {
    update(cx, |prefs| prefs.open_files_with = choice);
}

/// Sets where HTML files open, and keeps it for the next launch.
pub fn set_open_html_files_with(choice: OpenHtmlWith, cx: &mut App) {
    update(cx, |prefs| prefs.open_html_files_with = choice);
}

/// Sets where web links open, and keeps it for the next launch.
pub fn set_open_links_with(choice: OpenLinksWith, cx: &mut App) {
    update(cx, |prefs| prefs.open_links_with = choice);
}

/// Sets after how many minutes a browser tab that does not show is unloaded,
/// `None` for never, and keeps it for the next launch.
pub fn set_unload_hidden_tabs_after(minutes: Option<u32>, cx: &mut App) {
    update(cx, |prefs| prefs.unload_hidden_tabs_after = minutes);
}

/// Sets which project the Pull Requests and Issues pages open on, and keeps
/// it for the next launch.
pub fn set_listings_open_on(choice: OpenOn, cx: &mut App) {
    update(cx, |prefs| prefs.listings_open_on = choice);
}

/// Sets the language, and keeps it for the next launch.
pub fn set_language(choice: Language, cx: &mut App) {
    update(cx, |prefs| prefs.language = choice);
}

/// Sets how tern tells the user, and keeps it for the next launch. A new
/// mode starts the Dock icon's count afresh, as upstream's does.
pub fn set_notification_mode(mode: NotificationMode, cx: &mut App) {
    if get(cx).notification_mode != mode {
        tern_notifications_view::notify::seen(cx);
    }
    update(cx, |prefs| prefs.notification_mode = mode);
}

pub fn set_in_app_notifications(enabled: bool, cx: &mut App) {
    update(cx, |prefs| prefs.in_app_notifications = enabled);
    if !enabled {
        tern_notifications_view::toast::forget(tern_notifications::present::DismissToasts::All, cx);
    }
}

/// Keeps the thread panel beside the conversation or lets it open as a
/// popover, and keeps that for the next launch.
pub fn set_thread_panel_pinned(pinned: bool, cx: &mut App) {
    update(cx, |prefs| prefs.thread_panel_pinned = pinned);
}

/// Changes the thread panel's sections, and keeps them for the next launch.
pub fn update_thread_sections(cx: &mut App, change: impl FnOnce(&mut SectionChoices)) {
    update(cx, |prefs| change(&mut prefs.thread_sections));
}

/// Turns switching Claude accounts on a usage limit on or off, and keeps it
/// for the next launch.
pub fn set_auto_switch_claude(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.auto_switch_claude = on);
}

/// Turns going back to the first Claude account on or off, and keeps it
/// for the next launch.
pub fn set_claude_return_to_higher(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.claude_return_to_higher = on);
}

/// Shows or hides the device's frame in the device panel, and keeps it for
/// the next launch.
pub fn set_device_frame(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.device_frame = on);
}

fn set_simulator_keyboard(keyboard: DeviceKeyboard, cx: &mut App) {
    update(cx, |prefs| prefs.simulator_keyboard = keyboard);
}

/// Lets a device float over the conversation on its own, or not, and keeps
/// it for the next launch.
pub fn set_auto_float(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.auto_float = on);
}

/// Whether a file edited in the panel saves on its own, read without
/// copying the rest of the settings, as each edit asks.
pub fn auto_save(cx: &App) -> bool {
    cx.try_global::<Prefs>().is_none_or(|prefs| prefs.auto_save)
}

/// Saves edited files on their own or only when the user saves them, and
/// keeps it for the next launch.
pub fn set_auto_save(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.auto_save = on);
}

/// Whether a minimap shows beside a file's code, read without copying the rest
/// of the settings, as each frame with a file asks.
pub fn minimap(cx: &App) -> bool {
    cx.try_global::<Prefs>().is_none_or(|prefs| prefs.minimap)
}

/// Shows a minimap beside the code of the files in the panel, or leaves it out,
/// and keeps it for the next launch.
pub fn set_minimap(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.minimap = on);
}

/// Lists skills in the composer's `/` menu, or leaves them to `$`, and
/// keeps it for the next launch.
pub fn set_skills_in_slash_menu(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.skills_in_slash_menu = on);
}

/// Sets what a message sent while a run goes does, and keeps it for the
/// next launch.
pub fn set_follow_up(choice: FollowUp, cx: &mut App) {
    update(cx, |prefs| prefs.follow_up = choice);
}

/// Remembers the options `selection` sets for its model, so picking the
/// model again brings them back, and keeps them for the next launch. Returns
/// whether they changed.
pub fn remember_model_options(selection: &ModelSelection, cx: &mut App) -> bool {
    let mut prefs = get(cx);
    // Saved only when they change, as a pick that sets nothing new is
    // common.
    let changed = prefs.model_options.remember(selection);
    if changed {
        let _ = save(&prefs);
        install(prefs, cx);
    }
    changed
}

/// Sets the Xcode to read simulator art from, or `None` to find it as
/// `xcrun` does, and keeps it for the next launch.
pub fn set_xcode_path(path: Option<String>, cx: &mut App) {
    update(cx, |prefs| prefs.xcode_path = path);
}

/// Shows or hides a provider's usage in the thread panel, and keeps it for the
/// next launch.
pub fn set_usage_provider(instance: &str, visible: bool, cx: &mut App) {
    update(cx, |prefs| prefs.usage_providers.set(instance, visible));
}

/// Moves a provider in the thread panel and saves the new order for the next launch.
pub fn move_usage_provider(
    providers: &[tern_protocol::server::ServerProvider],
    from: &str,
    to: &str,
    cx: &mut App,
) -> std::io::Result<()> {
    let mut prefs = get(cx);
    if prefs.usage_providers.move_provider(providers, from, to) {
        save(&prefs)?;
        install(prefs, cx);
    }
    Ok(())
}

/// Folds the sidebar's group `key`, or unfolds it, and keeps it for the
/// next launch.
pub fn toggle_group(key: &str, cx: &mut App) {
    update(cx, |prefs| {
        if !prefs.collapsed_groups.remove(key) {
            prefs.collapsed_groups.insert(key.to_owned());
        }
    });
}

/// Takes what the sidebar keeps of a project of the server at `origin` by its
/// folder along to the folder it was moved to, and keeps it for the next
/// launch: how it and its threads are listed, and whether its group is folded.
pub fn move_project_folder(origin: &str, from: &str, to: &str, cx: &mut App) {
    let mut prefs = get(cx);
    let listed = prefs.sidebar.move_folder(origin, from, to);
    let folded = prefs.collapsed_groups.remove(&key_of_folder(from));
    if folded {
        prefs.collapsed_groups.insert(key_of_folder(to));
    }
    if listed || folded {
        update(cx, |kept| *kept = prefs);
    }
}

/// Makes `editor` the one a click opens files in, and keeps it for the next
/// launch.
pub fn set_last_editor(editor: &str, cx: &mut App) {
    if get(cx).last_editor.as_deref() != Some(editor) {
        update(cx, |prefs| prefs.last_editor = Some(editor.to_owned()));
    }
}

/// Opens markdown files rendered, or as their code, and keeps it for the
/// next launch.
pub fn set_render_markdown(rendered: bool, cx: &mut App) {
    update(cx, |prefs| prefs.render_markdown = rendered);
}

/// Keeps what the Files tab keeps for the next launch, when it changed.
pub fn set_files(kept: Kept, cx: &mut App) {
    if get(cx).files != kept {
        update(cx, |prefs| prefs.files = kept);
    }
}

/// Sets how wide the sidebar is, and keeps it for the next launch.
pub fn set_sidebar_width(pixels: f32, cx: &mut App) {
    let pixels = pixels.round().clamp(0., f32::from(u16::MAX)) as u16;
    if get(cx).sidebar_width != pixels {
        update(cx, |prefs| prefs.sidebar_width = pixels);
    }
}

/// Sets how wide the conversation grows, and keeps it for the next launch.
pub fn set_chat_width(choice: ChatWidth, cx: &mut App) {
    update(cx, |prefs| prefs.chat_width = choice);
}

pub fn set_show_message_rail(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.show_message_rail = on);
}

pub fn set_continue_markdown_lists(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.continue_markdown_lists = on);
}

/// Shows the chat's Mermaid code blocks as diagrams, or as their code, and
/// keeps it for the next launch.
pub fn set_chat_diagrams(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.chat_diagrams = on);
}

/// Sets the size of tern's text, keeps it for the next launch, and redraws.
pub fn set_text_size(choice: TextSize, cx: &mut App) {
    update(cx, |prefs| prefs.text_size = choice);
    apply_text_size(cx);
}

/// The panel and drawer layout where the panel's size goes by `by`.
pub fn panels_sized_by(by: &SizedBy, cx: &App) -> PanelLayouts {
    cx.try_global::<Prefs>()
        .map(|prefs| prefs.panel_sizes.layouts(prefs.panels, by))
        .unwrap_or_default()
}

/// Keeps the panel and drawer layout for the next launch. What it changes
/// holds beside every thread and page, so a new size of the panel goes to
/// [`update_panels_sized_by`].
pub fn update_panels(change: impl FnOnce(&mut PanelLayouts), cx: &mut App) {
    update_panels_sized_by(&SizedBy::default(), change, cx);
}

/// Keeps the panel and drawer layout for the next launch, and a size it gives
/// the panel only for where its size goes by `by`.
pub fn update_panels_sized_by(by: &SizedBy, change: impl FnOnce(&mut PanelLayouts), cx: &mut App) {
    let current = get(cx);
    let (mut panels, mut sizes) = (current.panels, current.panel_sizes.clone());
    sizes.change(&mut panels, by, change);
    if panels != current.panels || sizes != current.panel_sizes {
        update(cx, |prefs| {
            prefs.panels = panels;
            prefs.panel_sizes = sizes;
        });
    }
}

/// Changes what the tool panel has a size of its own for, and keeps it for
/// the next launch.
pub fn update_panel_sizes(change: impl FnOnce(&mut PanelSizes), cx: &mut App) {
    let current = cx
        .try_global::<Prefs>()
        .map(|prefs| prefs.panel_sizes.clone())
        .unwrap_or_default();
    let mut sizes = current.clone();
    change(&mut sizes);
    if sizes != current {
        update(cx, |prefs| prefs.panel_sizes = sizes);
    }
}

/// Sizes tern's text as the setting says. The windows take it as their rem
/// size, so spacing measured in rems follows it.
pub fn apply_text_size(cx: &mut App) {
    let size = px(get(cx).text_size.pixels());
    if cx.theme().font_size != size {
        Theme::update(cx, |theme| theme.font_size = size);
    }
}

/// Sets light or dark, keeps it for the next launch, and redraws.
pub fn set_appearance(choice: Appearance, cx: &mut App) {
    update(cx, |prefs| prefs.appearance = choice);
    apply_appearance(None, cx);
}

/// Draws tern as the appearance setting says, reading macOS's appearance
/// from `window` when one is at hand.
pub fn apply_appearance(window: Option<&mut Window>, cx: &mut App) {
    let prefs = get(cx);
    let preview = cx.try_global::<themes::Preview>();
    let mode = preview.map_or_else(
        || match prefs.appearance {
            Appearance::System => window
                .as_ref()
                .map_or_else(|| cx.window_appearance(), |w| w.appearance())
                .into(),
            Appearance::Light => ThemeMode::Light,
            Appearance::Dark => ThemeMode::Dark,
        },
        |preview| preview.mode,
    );
    let palette = |mode| {
        if let Some(preview) = preview.filter(|preview| preview.mode == mode) {
            return Some(("tern Preview", &preview.palette));
        }
        let theme = prefs.themes.selected(mode)?;
        Some((theme.name.as_str(), theme.palette(mode)?))
    };
    // Detach the preview values from App before installing the resolved pair.
    let light = palette(ThemeMode::Light).map(|(name, palette)| (name, palette.clone()));
    let dark = palette(ThemeMode::Dark).map(|(name, palette)| (name, palette.clone()));
    tern_ui::theme::apply_palettes(
        light.as_ref().map(|(name, palette)| (*name, palette)),
        dark.as_ref().map(|(name, palette)| (*name, palette)),
        mode,
        cx,
    );
    // A theme may carry a text size of its own.
    apply_text_size(cx);
    tern_ui::surfaces::apply_backdrop(cx);
}

/// Points tern at a `docker` CLI, or lets it look for one itself with
/// `None`, and keeps it for the next launch.
pub fn set_docker_cli(path: Option<String>, cx: &mut App) {
    let path = path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    if get(cx).docker_cli != path {
        update(cx, |prefs| prefs.docker_cli = path);
    }
}

/// Points tern at a `git` CLI, or lets it look for one itself with `None`,
/// and keeps it for the next launch.
pub fn set_git_cli(path: Option<String>, cx: &mut App) {
    let path = path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    if get(cx).git_cli != path {
        update(cx, |prefs| prefs.git_cli = path);
    }
}

/// Points tern at a Node for its server; empty or `None` finds it.
pub fn set_node_path(path: Option<String>, cx: &mut App) {
    let path = path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    if get(cx).node_path != path {
        update(cx, |prefs| prefs.node_path = path);
    }
}

/// Remembers that the user removed this Mac's server at `origin`, or with
/// `dismissed` false, that they added it again.
pub fn set_local_dismissed(origin: &str, dismissed: bool, cx: &mut App) {
    if get(cx).dismissed_local.contains(origin) != dismissed {
        update(cx, |prefs| {
            if dismissed {
                prefs.dismissed_local.insert(origin.to_owned());
            } else {
                prefs.dismissed_local.remove(origin);
            }
        });
    }
}

/// Hides `server`'s MCP startup notices of `failure` in every thread, or with
/// `muted` false shows them again, and keeps it for the next launch.
pub fn set_mcp_notice_muted(server: &str, failure: McpStartupFailure, muted: bool, cx: &mut App) {
    let mut list = get(cx).muted_mcp_notices;
    let changed = if muted {
        list.mute(server, failure)
    } else {
        list.unmute(server, failure)
    };
    if changed {
        update(cx, |prefs| prefs.muted_mcp_notices = list);
    }
}

/// Keeps the keyboard shortcuts the user changed for the next launch.
pub fn set_keybindings(overrides: Overrides, cx: &mut App) {
    update(cx, |prefs| prefs.keybindings = overrides);
}

fn update(cx: &mut App, change: impl FnOnce(&mut Prefs)) {
    let mut prefs = get(cx);
    change(&mut prefs);
    // A setting that cannot be saved still holds until the app quits.
    let _ = save(&prefs);
    install(prefs, cx);
}

/// Holds `prefs` for the app, and tells its text which language they choose.
pub fn install(prefs: Prefs, cx: &mut App) {
    cx.set_global(tern_devices_view::prefs::Prefs {
        device_frame: prefs.device_frame,
        simulator_keyboard: prefs.simulator_keyboard,
        xcode_path: prefs.xcode_path.clone(),
        save_device_frame: set_device_frame,
        save_simulator_keyboard: set_simulator_keyboard,
        save_xcode_path: set_xcode_path,
    });
    cx.set_global(tern_providers_view::prefs::AccountOrderPrefs {
        orders: prefs.account_display_orders.clone(),
        save: |orders, cx| {
            let mut prefs = get(cx);
            prefs.account_display_orders = Arc::new(orders);
            save(&prefs)?;
            install(prefs, cx);
            Ok(())
        },
    });
    cx.set_global(tern_providers_view::prefs::Prefs {
        auto_switch_claude: prefs.auto_switch_claude,
        claude_return_to_higher: prefs.claude_return_to_higher,
        save_auto_switch_claude: set_auto_switch_claude,
        save_claude_return_to_higher: set_claude_return_to_higher,
    });
    cx.set_global(tern_notifications_view::prefs::Prefs {
        mode: prefs.notification_mode,
        in_app: prefs.in_app_notifications,
        save_mode: |mode, cx| {
            set_notification_mode(mode, cx);
            crate::set_menus(cx);
        },
        save_in_app: set_in_app_notifications,
    });
    cx.set_global(tern_docker_view::prefs::Prefs {
        docker_cli: prefs.docker_cli.clone(),
        save_docker_cli: set_docker_cli,
    });
    cx.set_global(tern_preview_view::prefs::Prefs {
        unload_after_minutes: prefs.unload_hidden_tabs_after,
        save_unload_after: set_unload_hidden_tabs_after,
    });
    cx.set_global(tern_git_view::prefs::Prefs {
        git_cli: prefs.git_cli.clone(),
        save_git_cli: set_git_cli,
    });
    cx.set_global(tern_sidebar_view::prefs::Prefs {
        sidebar: prefs.sidebar.clone(),
        save_sidebar: |sidebar, cx| update(cx, |prefs| prefs.sidebar = sidebar),
    });
    cx.set_global(tern_connections_view::prefs::Prefs {
        local_port: prefs.local_port,
        node_path: prefs.node_path.clone(),
        save_node_path: set_node_path,
        dismissed_local: prefs.dismissed_local.clone(),
        save_local_dismissed: set_local_dismissed,
    });
    cx.set_global(text::ChosenLocale(prefs.language.locale()));
    cx.set_global(prefs);
}

#[cfg(test)]
mod tests {
    use tern_panel_view::placement::{Dock, Surface};

    use super::*;

    #[test]
    fn usage_period_is_independent_of_saved_preferences() {
        let without_period = parse(r#"{"appearance":"light"}"#);
        assert_eq!(without_period.appearance, Appearance::Light);
        for saved in [
            r#"{"appearance":"light","windowDays":30}"#,
            r#"{"appearance":"light","windowDays":"invalid"}"#,
        ] {
            assert_eq!(parse(saved), without_period);
        }
    }

    #[test]
    fn github_star_dismissal_from_an_older_preferences_file_is_dropped() {
        let without_dismissal = parse(r#"{"language":"ko"}"#);
        let with_dismissal = parse(r#"{"language":"ko","githubStarPromptDismissed":true}"#);
        assert_eq!(with_dismissal, without_dismissal);
        assert!(!written(&with_dismissal).contains("githubStarPromptDismissed"));
    }

    #[test]
    fn text_sizes_stay_in_range() {
        assert_eq!(TextSize::default().pixels(), 16.);
        assert_eq!(TextSize::new(12).map(TextSize::pixels), Some(12.));
        assert_eq!(TextSize::new(20).map(TextSize::pixels), Some(20.));
        assert_eq!(TextSize::new(11), None);
        assert_eq!(TextSize::new(21), None);
        assert_eq!(TextSize::new(300), None);
        let all: Vec<f32> = TextSize::all().map(TextSize::pixels).collect();
        assert_eq!(all.first(), Some(&12.));
        assert_eq!(all.last(), Some(&20.));
        assert_eq!(all.len(), 9);
    }

    #[test]
    fn missing_settings_take_their_defaults() {
        assert_eq!(parse("{}"), Prefs::default());
        assert_eq!(parse("not json"), Prefs::default());
        assert_eq!(parse("[1, 2]"), Prefs::default());
        let some = parse(r#"{"appearance": "dark", "chatWidth": "wide"}"#);
        assert_eq!(
            some,
            Prefs {
                appearance: Appearance::Dark,
                chat_width: ChatWidth::Wide,
                ..Prefs::default()
            }
        );
    }

    #[test]
    fn html_files_open_in_tern_until_the_user_picks_the_browser() {
        let opens = |text: &str| parse(text).open_html_files_with;
        assert_eq!(opens("{}"), OpenHtmlWith::Tern);
        assert_eq!(opens(r#"{"openFilesWith": "tern"}"#), OpenHtmlWith::Tern);
        assert_eq!(opens(r#"{"openFilesWith": "finder"}"#), OpenHtmlWith::Tern);
        // Someone who had every file open elsewhere keeps the browser, until
        // the setting of its own says otherwise.
        for files in ["browser", "default-app"] {
            let old = format!(r#"{{"openFilesWith": "{files}"}}"#);
            assert_eq!(opens(&old), OpenHtmlWith::Browser, "{files}");
            let new = format!(r#"{{"openFilesWith": "{files}", "openHtmlFilesWith": "tern"}}"#);
            assert_eq!(opens(&new), OpenHtmlWith::Tern, "{files}");
        }
        let prefs = Prefs {
            open_html_files_with: OpenHtmlWith::Browser,
            ..Prefs::default()
        };
        assert_eq!(parse(&written(&prefs)), prefs);
    }

    #[test]
    fn web_links_open_in_the_browser_until_the_user_picks_tern() {
        assert_eq!(parse("{}").open_links_with, OpenLinksWith::Browser);
        let prefs = Prefs {
            open_links_with: OpenLinksWith::Tern,
            ..Prefs::default()
        };
        assert_eq!(parse(&written(&prefs)), prefs);
    }

    #[test]
    fn a_hidden_tab_is_unloaded_after_a_minute_until_the_user_sets_another_time_or_none() {
        let of = |written: &str| {
            let file = format!(r#"{{ "unloadHiddenTabsAfterMinutes": {written} }}"#);
            parse(&file).unload_hidden_tabs_after
        };
        assert_eq!(parse("{}").unload_hidden_tabs_after, Some(1));
        for (written, minutes) in [
            ("30", Some(30)),
            ("null", None),
            ("600", Some(240)),
            ("0", Some(1)),
            ("\"never\"", Some(1)),
        ] {
            assert_eq!(of(written), minutes, "{written}");
        }
        for minutes in [None, Some(240)] {
            let prefs = Prefs {
                unload_hidden_tabs_after: minutes,
                ..Prefs::default()
            };
            assert_eq!(parse(&written(&prefs)), prefs);
        }
    }

    #[test]
    fn the_listing_pages_open_on_the_current_project_until_the_user_picks_all() {
        assert_eq!(parse("{}").listings_open_on, OpenOn::CurrentProject);
        assert_eq!(
            parse(r#"{"listingsOpenOn": "everything"}"#).listings_open_on,
            OpenOn::CurrentProject
        );
        let prefs = Prefs {
            listings_open_on: OpenOn::AllProjects,
            ..Prefs::default()
        };
        assert_eq!(parse(&written(&prefs)), prefs);
    }

    #[test]
    fn message_rail_defaults_on_and_remembers_both_choices() {
        assert!(Prefs::default().show_message_rail);
        let mut prefs = parse(r#"{"chatWidth":"wide"}"#);
        assert!(prefs.show_message_rail);
        assert!(parse(r#"{"showMessageRail":"off"}"#).show_message_rail);
        for show in [false, true] {
            prefs.show_message_rail = show;
            assert_eq!(parse(&written(&prefs)), prefs);
        }
    }

    #[test]
    fn list_continuation_is_on_for_old_prefs_and_saves_an_explicit_off() {
        let old = r#"{"appearance":"dark","chatWidth":"wide"}"#;
        let mut prefs = parse(old);
        assert!(prefs.continue_markdown_lists);
        prefs.continue_markdown_lists = false;
        assert_eq!(parse(&written(&prefs)), prefs);
    }

    #[test]
    fn chat_diagrams_are_on_for_old_prefs_and_save_an_explicit_off() {
        let mut prefs = parse(r#"{"appearance":"dark"}"#);
        assert!(prefs.chat_diagrams);
        prefs.chat_diagrams = false;
        let saved = written(&prefs);
        assert_eq!(parse(&saved), prefs);
        assert!(!parse(r#"{"chatMermaidDiagrams": false}"#).chat_diagrams);
        assert!(parse(r#"{"chatMermaidDiagrams": "no"}"#).chat_diagrams);
    }

    #[test]
    fn the_minimap_is_on_for_old_prefs_and_saves_an_explicit_off() {
        let mut prefs = parse(r#"{"autoSave":false}"#);
        assert!(prefs.minimap);
        prefs.minimap = false;
        assert_eq!(parse(&written(&prefs)), prefs);
        assert!(parse(r#"{"minimap":"off"}"#).minimap);
    }

    #[test]
    fn unknown_values_take_their_defaults() {
        let prefs = parse(
            r#"{"openFilesWith": "vim", "openHtmlFilesWith": "finder", "openLinksWith": "safari", "appearance": "sepia", "language": "fr",
                "notifications": "yes", "chatWidth": "huge", "textSize": 40,
                "terminalDrawerWidth": 20, "threadPanelPinned": "no", "deviceFrame": 1, "simulatorKeyboard": "both",
                "xcodePath": ""}"#,
        );
        assert_eq!(prefs, Prefs::default());
        assert_eq!(parse(r#"{"textSize": 15.5}"#).text_size, TextSize::DEFAULT);
        assert_eq!(parse(r#"{"textSize": -1}"#).text_size, TextSize::DEFAULT);
        assert_eq!(parse(r#"{"textSize": "18"}"#).text_size, TextSize::DEFAULT);
    }

    #[test]
    fn the_older_notifications_switch_carries_over() {
        let mode = |text: &str| parse(text).notification_mode;
        assert_eq!(
            mode(r#"{"notifications": true}"#),
            NotificationMode::Notifications
        );
        assert_eq!(mode(r#"{"notifications": false}"#), NotificationMode::Off);
        assert_eq!(
            mode(r#"{"notifications": true, "notificationMode": "sound"}"#),
            NotificationMode::Sound
        );
        // A new install starts as upstream does, with notifications off.
        assert_eq!(mode("{}"), NotificationMode::Off);
    }

    #[test]
    fn a_retired_choice_of_how_to_switch_leaves_automatic_switching_as_it_was() {
        // tern once stored how it picked an account, and before that a time
        // to switch and a strategy.
        for retired in [
            r#""claudeSwitchMode": "smart", "claudeSwitchWhen": "beforeWarning", "claudeSwitchStrategy": "mostRoom""#,
            r#""claudeSwitchWhen": "beforeWarning", "claudeSwitchStrategy": "mostRoom""#,
            r#""claudeSwitchMode": "fastest""#,
        ] {
            for on in [true, false] {
                let prefs = parse(&format!(
                    r#"{{"autoSwitchClaudeAccount": {on}, "claudeReturnToFirst": true, {retired}}}"#
                ));
                let kept = Prefs {
                    auto_switch_claude: on,
                    claude_return_to_higher: true,
                    ..Prefs::default()
                };
                assert_eq!(prefs, kept, "{retired}");
                let text = written(&prefs);
                assert!(!text.contains("claudeSwitch"), "{retired}");
                assert_eq!(parse(&text), prefs);
            }
        }
    }

    #[test]
    fn old_usage_visibility_choices_carry_over_without_setting_an_order() {
        let prefs = parse(
            r#"{"usageProvidersShown":["antigravity","codex"],"usageProvidersHidden":["claudeAgent"]}"#,
        );
        assert_eq!(prefs.usage_providers.shown(), ["antigravity", "codex"]);
        assert_eq!(prefs.usage_providers.hidden(), ["claudeAgent"]);
        assert!(prefs.usage_providers.order().is_empty());
        assert_eq!(parse(&written(&prefs)), prefs);
    }

    #[test]
    fn account_display_orders_survive_a_settings_round_trip() {
        use tern_providers::provider_settings::Service;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"retired":true}"#).unwrap();
        let saved = json!({"work":{"driver":"codex","displayName":"Work"}});
        let instances =
            tern_providers::accounts::instances(Service::Codex, &[], saved.as_object().unwrap());
        let mut prefs = Prefs::default();
        assert!(Arc::make_mut(&mut prefs.account_display_orders).move_by(
            "ws://one.invalid",
            Service::Codex,
            instances,
            "codex",
            1,
        ));
        save_at(&path, &prefs).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert_eq!(parse(&text), prefs);
        assert!(!text.contains("retired"));
        assert!(!text.contains("displayName"));
        assert_eq!(parse(r#"{"accountDisplayOrders":false}"#), Prefs::default());
    }

    #[test]
    fn saving_writes_every_setting_and_leaves_out_unset_ones() {
        let prefs = Prefs {
            chat_width: ChatWidth::Full,
            text_size: TextSize::new(18).unwrap(),
            notification_mode: NotificationMode::Sound,
            in_app_notifications: true,
            panels: {
                let mut panels = PanelLayouts::default();
                panels.move_to(Surface::Tools, Dock::Bottom);
                panels
            },
            panel_sizes: PanelSizes::read(Some(&json!([
                {"page": "workflows", "width": 720},
                {"server": "ws://127.0.0.1:3773", "thread": "thread-1", "height": 420},
            ]))),
            panel_tools: ToolLayout::from_keys(["explorer"]),
            thread_panel_pinned: true,
            thread_sections: SectionChoices::from_keys(["tasks"], ["git"], ["limits"]),
            usage_providers: ProviderChoices::from_keys(
                ["grok"],
                ["codex"],
                ["antigravity", "claudeAgent", "codex", "grok"],
            ),
            auto_switch_claude: true,
            claude_return_to_higher: true,
            collapsed_groups: ["folder:/work/tern".to_owned()].into(),
            sidebar_width: 320,
            device_frame: false,
            simulator_keyboard: DeviceKeyboard::Software,
            auto_float: false,
            skills_in_slash_menu: false,
            follow_up: FollowUp::Queue,
            xcode_path: Some("/Applications/Xcode-beta.app".into()),
            docker_cli: Some("/opt/docker/bin/docker".into()),
            git_cli: Some("/opt/git/bin/git".into()),
            local_port: Some(59527),
            dismissed_local: ["ws://127.0.0.1:3773".to_owned()].into(),
            muted_mcp_notices: {
                let mut muted = MutedNotices::default();
                muted.mute("node_repl", McpStartupFailure::MissingDesktopApp);
                muted.mute("notion", McpStartupFailure::SignIn);
                muted
            },
            keybindings: Overrides::read(
                Some(&json!({"sidebar.toggle": "cmd-shift-b", "chat.new": null})),
                crate::keymap::commands(),
            ),
            ..Prefs::default()
        };
        assert_eq!(parse(&written(&prefs)), prefs);
        // Going back to finding Xcode leaves no path behind.
        let automatic = Prefs {
            xcode_path: None,
            ..prefs.clone()
        };
        let text = written(&automatic);
        assert!(!text.contains("xcodePath"));
        assert_eq!(parse(&text), automatic);
        // Every default shortcut and a panel never resized leave none behind.
        let defaults = Prefs {
            keybindings: Overrides::default(),
            panel_sizes: PanelSizes::default(),
            ..automatic
        };
        let text = written(&defaults);
        assert!(!text.contains("keybindings") && !text.contains("panelSizes"));
        assert_eq!(parse(&text), defaults);
    }

    #[test]
    fn the_one_panel_size_of_earlier_versions_loads_and_goes_at_the_next_save() {
        let old = r#"{"appearance": "dark", "panelWidth": 1200, "panelHeight": 1000, "panelSizes": [{"page": "issues", "width": 720}]}"#;
        let prefs = parse(old);
        assert_eq!(prefs.appearance, Appearance::Dark);
        assert_eq!(prefs.panels, PanelLayouts::default());
        assert!(!prefs.panel_sizes.is_empty());
        let text = written(&prefs);
        assert!(!text.contains("panelWidth") && !text.contains("panelHeight"));
        assert_eq!(parse(&text), prefs);
    }

    #[test]
    fn the_work_boards_settings_load_and_go_at_the_next_save() {
        let old = r#"{"appearance": "dark", "workBoardIssues": "mine", "workBoardStarted": [{"thread": "thread-1", "repository": "example/tern", "number": 543}]}"#;
        let prefs = parse(old);
        assert_eq!(prefs.appearance, Appearance::Dark);
        let text = written(&prefs);
        assert!(!text.contains("workBoard"));
        assert_eq!(parse(&text), prefs);
    }

    /// Switching between light and dark keeps the dialog backdrop tern sets,
    /// once gpui-component has caught up with the switch.
    #[gpui_kit::test]
    fn the_dialog_backdrop_outlasts_a_theme_switch(cx: &mut gpui_kit::TestAppContext) {
        let show = |appearance, cx: &mut App| {
            cx.set_global(Prefs {
                appearance,
                ..Prefs::default()
            });
            apply_appearance(None, cx);
        };
        // At launch, gpui-component starts and the saved appearance is drawn
        // in the same update.
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            show(Appearance::Light, cx);
        });
        for appearance in [Appearance::Light, Appearance::Dark, Appearance::Light] {
            cx.update(|cx| show(appearance, cx));
            cx.run_until_parked();
            cx.update(|cx| {
                let theme = cx.theme();
                assert_eq!(
                    theme.overlay,
                    (theme.background).opacity(tern_ui::surfaces::BACKDROP_OPACITY),
                    "{appearance:?}"
                );
            });
        }
    }
}
