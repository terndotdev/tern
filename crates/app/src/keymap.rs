//! The keyboard shortcuts tern binds: each command with its default, bound
//! in GPUI with the user's changes from the settings over the defaults.
//!
//! Changing a shortcut rebinds tern's commands at once and sets the menus
//! again, so the menu bar and the command palette show the shortcut that
//! works now.

use std::rc::Rc;
use std::sync::LazyLock;

use gpui_kit::*;
use tern_shortcuts_view::keybindings::{self, Command, Group, Overrides};

use crate::prefs;
use crate::*;
use tern_conversation_view::file_panel;
use tern_l10n::Locale;
use tern_scheduled_view::workflows::CloseWorkflows;
use tern_search_view::RevealPickedFile;
use tern_sidebar_interface::{
    JumpToThread1, JumpToThread2, JumpToThread3, JumpToThread4, JumpToThread5, JumpToThread6,
    JumpToThread7, JumpToThread8, JumpToThread9,
};
use tern_sidebar_view::archive::CloseArchive;
use tern_terminal_view::{
    ClearTerminal, CloseTerminal, NewTerminal, NextTerminal, PreviousTerminal, ToggleTerminal,
};

/// A command tern binds, with the action it runs and its name.
pub struct Shortcut {
    pub command: Command,
    pub group: Group,
    action: fn() -> Box<dyn Action>,
    label: fn(Locale) -> String,
}

impl Shortcut {
    /// The command's name in `locale`, without the ellipsis its menu item
    /// ends with.
    pub fn label(&self, locale: Locale) -> String {
        let mut label = (self.label)(locale);
        if let Some(bare) = label.strip_suffix('…') {
            label.truncate(bare.len());
        }
        label
    }
}

macro_rules! shortcut {
    ($group:ident, $id:literal, $default:expr, $context:expr, $action:expr, |$t:ident| $label:expr) => {
        Shortcut {
            command: Command {
                id: $id,
                default: $default,
                context: $context,
            },
            group: Group::$group,
            action: || Box::new($action),
            label: |locale| {
                let $t = crate::l10n::strings(locale);
                $label.into()
            },
        }
    };
    // A feature's own text, picked by the locale.
    ($group:ident, $id:literal, $default:expr, $context:expr, $action:expr, |locale $locale:ident| $label:expr) => {
        Shortcut {
            command: Command {
                id: $id,
                default: $default,
                context: $context,
            },
            group: Group::$group,
            action: || Box::new($action),
            label: |$locale| $label.into(),
        }
    };
}

pub(crate) use tern_ui::shortcut::PRIMARY_IS_CONTROL;

/// The default key on Command and Ctrl desktops, with an optional
/// alternative for Ctrl desktops to leave keys such as Ctrl+W to the shell.
macro_rules! primary_key {
    ($key:literal) => {
        $crate::keymap::primary_key!($key, concat!("ctrl-", $key))
    };
    ($key:literal, $control_key:expr) => {
        if $crate::keymap::PRIMARY_IS_CONTROL {
            $control_key
        } else {
            concat!("cmd-", $key)
        }
    };
}

pub(crate) use primary_key;

/// The key that renames what is selected in a list, as in the desktop's file
/// manager: Return on macOS, F2 on Linux and Windows.
pub(crate) const RENAME_KEY: &str = if PRIMARY_IS_CONTROL { "f2" } else { "enter" };

/// The primary modifier held during a mouse gesture.
pub fn primary_modifier(modifiers: Modifiers) -> bool {
    if PRIMARY_IS_CONTROL {
        modifiers.control
    } else {
        modifiers.platform
    }
}

/// Every command tern binds, in the order the settings list them, with the
/// shortcut tern gives it. The ids are upstream's where it has the command.
pub static SHORTCUTS: &[Shortcut] = &[
    // Only macOS draws the native menus GPUI installs.
    #[cfg(any(target_os = "linux", windows))]
    shortcut!(General, "app.menu", Some("f10"), None, ToggleAppMenu, |t| t
        .app_menu),
    shortcut!(
        General,
        "app.quit",
        Some(primary_key!("q")),
        None,
        Quit,
        |t| t.menu_quit
    ),
    shortcut!(
        General,
        "settings.open",
        Some(primary_key!(",")),
        None,
        OpenSettings,
        |t| t.open_settings
    ),
    shortcut!(
        General,
        "settings.close",
        Some("escape"),
        Some(settings_page::CONTEXT),
        CloseSettings,
        |t| t.back_to_app
    ),
    shortcut!(General, "server.add", None, None, AddServer, |t| t
        .menu_add_server),
    shortcut!(
        General,
        "commandPalette.toggle",
        Some(primary_key!("k")),
        None,
        ToggleCommandPalette,
        |locale l| tern_search_view::text::text(l).menu_command_palette
    ),
    shortcut!(
        General,
        "filePicker.toggle",
        Some(primary_key!("p")),
        None,
        ToggleFilePicker,
        |locale l| tern_search_view::text::text(l).menu_go_to_file
    ),
    shortcut!(
        General,
        "filePicker.reveal",
        Some(primary_key!("enter")),
        Some(tern_search_view::palette::FILE_PICKER_CONTEXT),
        RevealPickedFile,
        |locale l| tern_search_view::text::text(l).reveal_picked_file
    ),
    // Only where a file the panel shows has focus: upstream gives `mod+s`
    // to `composer.stash`, which tern does not have, so the key stays free
    // everywhere else.
    shortcut!(
        General,
        "file.save",
        Some(primary_key!("s")),
        Some(file_panel::CONTEXT),
        file_panel::SaveFile,
        |locale l| tern_conversation_view::text::text(l).menu_save_changes
    ),
    // Beside a browser tab's own key for the same (`tern_preview_view`), and
    // only in the file too: elsewhere the key stays free, and in a terminal
    // it is the shell's.
    shortcut!(
        General,
        "file.refresh",
        Some(primary_key!("r")),
        Some(file_panel::CONTEXT),
        file_panel::RefreshFile,
        |locale l| tern_conversation_view::text::text(l).menu_refresh_file
    ),
    shortcut!(
        General,
        "notifications.toggle",
        None,
        None,
        ToggleNotifications,
        |locale l| tern_notifications_view::text::text(l).notify_menu
    ),
    shortcut!(
        Threads,
        "chat.new",
        Some(primary_key!("n")),
        None,
        NewThread,
        |t| t.menu_new_thread
    ),
    shortcut!(
        Threads,
        "chat.newWithoutProject",
        Some(primary_key!("alt-n")),
        None,
        NewThreadWithoutProject,
        |t| t.menu_new_thread_without_project
    ),
    // Upstream's `mod+f`. The surface with focus decides where it finds
    // (`workspace/find.rs`).
    shortcut!(
        Threads,
        "chat.find",
        Some(primary_key!("f")),
        None,
        FindInThread,
        |locale l| tern_conversation_view::text::text(l).menu_find_in_thread
    ),
    shortcut!(
        Threads,
        "thread.find",
        None,
        None,
        FindThread,
        |locale l| tern_sidebar_view::text::text(l).menu_find_thread
    ),
    shortcut!(
        Threads,
        "thread.previous",
        Some(primary_key!("shift-[")),
        None,
        PreviousThread,
        |locale l| tern_sidebar_view::text::text(l).previous_thread
    ),
    shortcut!(
        Threads,
        "thread.next",
        Some(primary_key!("shift-]")),
        None,
        NextThread,
        |locale l| tern_sidebar_view::text::text(l).next_thread
    ),
    shortcut!(
        Threads,
        "thread.jump.1",
        Some(primary_key!("1")),
        None,
        JumpToThread1,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(1)
    ),
    shortcut!(
        Threads,
        "thread.jump.2",
        Some(primary_key!("2")),
        None,
        JumpToThread2,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(2)
    ),
    shortcut!(
        Threads,
        "thread.jump.3",
        Some(primary_key!("3")),
        None,
        JumpToThread3,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(3)
    ),
    shortcut!(
        Threads,
        "thread.jump.4",
        Some(primary_key!("4")),
        None,
        JumpToThread4,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(4)
    ),
    shortcut!(
        Threads,
        "thread.jump.5",
        Some(primary_key!("5")),
        None,
        JumpToThread5,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(5)
    ),
    shortcut!(
        Threads,
        "thread.jump.6",
        Some(primary_key!("6")),
        None,
        JumpToThread6,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(6)
    ),
    shortcut!(
        Threads,
        "thread.jump.7",
        Some(primary_key!("7")),
        None,
        JumpToThread7,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(7)
    ),
    shortcut!(
        Threads,
        "thread.jump.8",
        Some(primary_key!("8")),
        None,
        JumpToThread8,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(8)
    ),
    shortcut!(
        Threads,
        "thread.jump.9",
        Some(primary_key!("9")),
        None,
        JumpToThread9,
        |locale l| (tern_sidebar_view::text::text(l).jump_to_thread_n)(9)
    ),
    shortcut!(
        Threads,
        "thread.pin",
        Some(primary_key!("shift-p")),
        None,
        TogglePin,
        |locale l| tern_sidebar_view::text::text(l).pin_or_unpin
    ),
    shortcut!(
        Threads,
        "thread.settle",
        Some(primary_key!("shift-s")),
        None,
        ToggleSettle,
        |locale l| tern_sidebar_view::text::text(l).settle_or_unsettle
    ),
    // Bound in the workspace's context: a binding with no context counts as
    // the deepest. A text field's deeper binding keeps undoing typing there.
    shortcut!(
        Threads,
        "thread.undo",
        Some(primary_key!("z")),
        Some(workspace::CONTEXT),
        UndoThreadAction,
        |locale l| tern_sidebar_view::text::text(l).undo_thread_action
    ),
    shortcut!(
        Threads,
        "thread.regenerateTitle",
        None,
        None,
        RegenerateTitle,
        |locale l| tern_sidebar_view::text::text(l).regenerate_title
    ),
    // The search field and buttons of the sidebar and of the Workflows page are
    // in their contexts too, and keep the key (`workspace/sidebar/rename.rs`).
    shortcut!(
        Threads,
        "thread.rename",
        Some(RENAME_KEY),
        Some(workspace::RENAME_CONTEXT),
        RenameThread,
        |locale l| tern_sidebar_view::text::text(l).rename_selected
    ),
    shortcut!(
        Threads,
        "thread.steerQueuedMessage",
        Some(primary_key!("shift-enter")),
        None,
        SteerQueued,
        |locale l| tern_composer_view::text::text(l).send_next_queued
    ),
    shortcut!(
        Threads,
        "archive.close",
        Some("escape"),
        Some(tern_sidebar_view::archive::CONTEXT),
        CloseArchive,
        |locale l| tern_sidebar_view::text::text(l).close_archive
    ),
    shortcut!(
        Threads,
        "pullRequests.open",
        None,
        None,
        OpenPullRequests,
        |locale l| tern_listings_view::text::text(l).open_pull_requests
    ),
    shortcut!(
        Threads,
        "issues.open",
        None,
        None,
        OpenIssues,
        |locale l| tern_listings_view::text::text(l).open_issues
    ),
    shortcut!(
        Threads,
        "usage.open",
        Some(primary_key!("u")),
        None,
        OpenUsage,
        |locale l| tern_usage_view::text::text(l).open_usage
    ),
    shortcut!(
        Threads,
        "usage.close",
        Some("escape"),
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ClosePage,
        |locale l| tern_usage_view::text::text(l).close_usage
    ),
    shortcut!(
        Threads,
        "usage.period.day",
        None,
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowPastDay,
        |locale l| (tern_usage_view::text::text(l).show_period)(tern_usage::period::Period::Day)
    ),
    shortcut!(
        Threads,
        "usage.period.week",
        None,
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowWeek,
        |locale l| (tern_usage_view::text::text(l).show_period)(tern_usage::period::Period::Week)
    ),
    shortcut!(
        Threads,
        "usage.period.month",
        None,
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowMonth,
        |locale l| (tern_usage_view::text::text(l).show_period)(tern_usage::period::Period::Month)
    ),
    shortcut!(
        Threads,
        "usage.period.quarter",
        None,
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowQuarter,
        |locale l| (tern_usage_view::text::text(l).show_period)(tern_usage::period::Period::Quarter)
    ),
    shortcut!(
        Threads,
        "usage.cost",
        Some("c"),
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowCost,
        |locale l| (tern_usage_view::text::text(l).show_metric)(tern_usage::metric::Metric::Cost)
    ),
    shortcut!(
        Threads,
        "usage.tokens",
        Some("t"),
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowTokens,
        |locale l| (tern_usage_view::text::text(l).show_metric)(tern_usage::metric::Metric::Tokens)
    ),
    shortcut!(
        Threads,
        "usage.limits",
        Some("l"),
        Some(tern_usage_view::CONTEXT),
        tern_usage_view::ShowLimits,
        |locale l| (tern_usage_view::text::text(l).show_metric)(tern_usage::metric::Metric::Limits)
    ),
    shortcut!(
        Threads,
        "workflows.open",
        None,
        None,
        OpenWorkflows,
        |locale l| tern_scheduled_view::workflows::text::text(l).palette_open
    ),
    shortcut!(
        Threads,
        "workflows.close",
        Some("escape"),
        Some(tern_scheduled_view::workflows::CONTEXT),
        CloseWorkflows,
        |locale l| tern_scheduled_view::workflows::text::text(l).close
    ),
    shortcut!(
        Threads,
        "listings.close",
        Some("escape"),
        Some(tern_listings_view::CONTEXT),
        tern_listings_view::ClosePage,
        |locale l| tern_listings_view::text::text(l).back_to_threads
    ),
    shortcut!(
        Threads,
        "pullRequest.copyNumber",
        Some(primary_key!("shift-k")),
        None,
        CopyPullRequestNumber,
        |locale l| tern_git_view::text::text(l).copy_pull_request_number
    ),
    shortcut!(Threads, "git.stash", None, None, StashChanges, |locale l| {
        tern_git_view::text::text(l).stash_changes_ellipsis
    }),
    shortcut!(
        Threads,
        "pullRequest.checkout",
        None,
        None,
        OpenPullRequestInNewThread,
        |locale l| tern_git_view::text::text(l).checkout_pull_request
    ),
    shortcut!(
        Composer,
        "modelPicker.toggle",
        Some(primary_key!("shift-m")),
        None,
        ToggleModelPicker,
        |t| t.choose_model
    ),
    shortcut!(
        Composer,
        "composer.mode",
        Some(primary_key!("shift-a")),
        None,
        ToggleModePicker,
        |t| t.choose_permissions
    ),
    shortcut!(
        Composer,
        "composer.workspace",
        Some(primary_key!("shift-x")),
        None,
        ToggleWorkspacePicker,
        |locale l| tern_git_view::text::text(l).choose_workspace
    ),
    shortcut!(
        Composer,
        "composer.branch",
        Some(primary_key!("shift-g")),
        None,
        ToggleBranchPicker,
        |locale l| tern_git_view::text::text(l).choose_branch
    ),
    shortcut!(
        Composer,
        "composer.previousWorktree",
        Some(primary_key!("shift-l")),
        None,
        UsePreviousWorktree,
        |locale l| tern_git_view::text::text(l).use_previous_worktree
    ),
    shortcut!(
        Composer,
        "thread.editQueuedMessage",
        Some("alt-up"),
        Some(thread_view::COMPOSER_INPUT_CONTEXT),
        EditQueued,
        |locale l| tern_composer_view::text::text(l).edit_last_queued
    ),
    shortcut!(
        Composer,
        "composer.sendAlternate",
        Some(primary_key!("enter")),
        Some(thread_view::COMPOSER_INPUT_CONTEXT),
        SendAlternate,
        |locale l| tern_composer_view::text::text(l).send_alternate
    ),
    shortcut!(
        Composer,
        "composer.suggestions",
        None,
        None,
        ToggleSuggestions,
        |locale l| tern_composer_view::text::text(l).suggest_next_prompt
    ),
    shortcut!(
        View,
        "sidebar.toggle",
        Some(primary_key!("b")),
        None,
        ToggleSidebar,
        |locale l| tern_sidebar_view::text::text(l).toggle_sidebar
    ),
    shortcut!(
        View,
        "diff.toggle",
        Some(primary_key!("d")),
        None,
        ToggleChanges,
        |locale l| tern_git_view::text::text(l).toggle_changes
    ),
    shortcut!(
        View,
        "projectSearch.toggle",
        Some(primary_key!("shift-f")),
        None,
        ToggleProjectSearch,
        |locale l| tern_search_view::text::text(l).menu_find_in_project
    ),
    shortcut!(
        View,
        "pullRequest.toggle",
        None,
        None,
        TogglePullRequest,
        |locale l| tern_git_view::text::text(l).toggle_pull_request
    ),
    shortcut!(
        View,
        "sourceControl.toggle",
        None,
        None,
        ToggleSourceControl,
        |locale l| tern_git_view::text::text(l).toggle_source_control
    ),
    shortcut!(View, "docker.toggle", None, None, ToggleDocker, |locale l| {
        tern_docker_view::text::text(l).toggle_docker
    }),
    shortcut!(View, "devices.toggle", None, None, ToggleDevices, |locale l| {
        tern_devices_view::text::text(l).devices.toggle
    }),
    // Bound in the panel, around every tab, so it does nothing elsewhere. A
    // terminal's own Close Terminal, deeper in, takes the key first.
    shortcut!(
        View,
        "rightPanel.close",
        Some(primary_key!("w")),
        Some(tern_panel_view::tabs::CONTEXT),
        tern_panel_view::tabs::ClosePanelTab,
        |locale l| tern_panel_view::text::text(l).close_tab
    ),
    shortcut!(
        View,
        "terminal.toggle",
        Some(primary_key!("j", "ctrl-shift-j")),
        None,
        ToggleTerminal,
        |locale l| tern_terminal_view::text::text(l).toggle_terminal
    ),
    shortcut!(
        View,
        "threadPanel.toggle",
        Some(primary_key!("shift-b")),
        None,
        ToggleThreadPanel,
        |t| t.toggle_thread_panel
    ),
    shortcut!(
        View,
        "appearance.system",
        None,
        None,
        AppearanceSystem,
        |t| format!("{}: {}", t.menu_appearance, t.appearance_system)
    ),
    shortcut!(
        View,
        "appearance.light",
        None,
        None,
        AppearanceLight,
        |t| format!("{}: {}", t.menu_appearance, t.appearance_light)
    ),
    shortcut!(
        View,
        "appearance.dark",
        None,
        None,
        AppearanceDark,
        |t| format!("{}: {}", t.menu_appearance, t.appearance_dark)
    ),
    shortcut!(
        View,
        "language.system",
        None,
        None,
        LanguageSystem,
        |t| format!("{}: {}", t.menu_language, t.language_system)
    ),
    // Each language goes by its own name, as in the menu.
    shortcut!(
        View,
        "language.en",
        None,
        None,
        LanguageEnglish,
        |t| format!("{}: English", t.menu_language)
    ),
    shortcut!(
        View,
        "language.ko",
        None,
        None,
        LanguageKorean,
        |t| format!("{}: 한국어", t.menu_language)
    ),
    shortcut!(
        View,
        "openFiles.tern",
        None,
        None,
        OpenFilesInTern,
        |t| format!("{}: {}", t.menu_open_files, t.open_in_tern)
    ),
    shortcut!(
        View,
        "openFiles.defaultApp",
        None,
        None,
        OpenFilesWithDefaultApp,
        |t| format!("{}: {}", t.menu_open_files, t.open_with_their_app)
    ),
    shortcut!(
        View,
        "openFiles.finder",
        None,
        None,
        OpenFilesInFinder,
        |t| format!("{}: {}", t.menu_open_files, t.open_in_finder)
    ),
    shortcut!(
        View,
        "openFiles.browser",
        None,
        None,
        OpenFilesInBrowser,
        |t| format!("{}: {}", t.menu_open_files, t.open_in_browser)
    ),
    shortcut!(
        View,
        "openHtmlFiles.tern",
        None,
        None,
        OpenHtmlFilesInTern,
        |t| format!("{}: {}", t.menu_open_html_files, t.open_in_tern)
    ),
    shortcut!(
        View,
        "openHtmlFiles.defaultBrowser",
        None,
        None,
        OpenHtmlFilesInBrowser,
        |t| format!("{}: {}", t.menu_open_html_files, t.open_in_default_browser)
    ),
    shortcut!(
        View,
        "openLinks.tern",
        None,
        None,
        OpenLinksInTern,
        |t| format!("{}: {}", t.menu_open_links, t.open_in_tern)
    ),
    shortcut!(
        View,
        "openLinks.defaultBrowser",
        None,
        None,
        OpenLinksInBrowser,
        |t| format!("{}: {}", t.menu_open_links, t.open_in_default_browser)
    ),
    // Bound where a terminal has focus, which is the terminal's own
    // context; the rest of the app keeps these keys.
    shortcut!(
        Terminal,
        "terminal.new",
        Some(primary_key!("t", "ctrl-shift-t")),
        Some(tern_terminal_view::CONTEXT),
        NewTerminal,
        |locale l| tern_terminal_view::text::text(l).new_terminal
    ),
    shortcut!(
        Terminal,
        "terminal.close",
        Some(primary_key!("w", "ctrl-shift-w")),
        Some(tern_terminal_view::CONTEXT),
        CloseTerminal,
        |locale l| tern_terminal_view::text::text(l).close_terminal
    ),
    shortcut!(
        Terminal,
        "terminal.next",
        Some("ctrl-tab"),
        Some(tern_terminal_view::CONTEXT),
        NextTerminal,
        |locale l| tern_terminal_view::text::text(l).next_terminal
    ),
    shortcut!(
        Terminal,
        "terminal.previous",
        Some("ctrl-shift-tab"),
        Some(tern_terminal_view::CONTEXT),
        PreviousTerminal,
        |locale l| tern_terminal_view::text::text(l).previous_terminal
    ),
    // The terminal keeps its clear shortcut in its own context, even when
    // the same shortcut is used elsewhere (`keybindings::overlaps`).
    shortcut!(
        Terminal,
        "terminal.clear",
        Some(primary_key!("k", "ctrl-shift-k")),
        Some(tern_terminal_view::CONTEXT),
        ClearTerminal,
        |locale l| tern_terminal_view::text::text(l).clear_terminal
    ),
];

/// The commands of [`SHORTCUTS`], in its order.
pub fn commands() -> &'static [Command] {
    static COMMANDS: LazyLock<Vec<Command>> =
        LazyLock::new(|| SHORTCUTS.iter().map(|shortcut| shortcut.command).collect());
    &COMMANDS
}

/// The shortcut the command `id` has now, as the desktop shows it, or `None`
/// while it has none.
pub fn symbols_for(id: &str, cx: &App) -> Option<String> {
    keys_for(id, cx).map(|keys| keys.symbols())
}

/// The effective key, including defaults displaced by another command.
pub fn keys_for(id: &str, cx: &App) -> Option<keybindings::Keys> {
    let overrides = prefs::get(cx).keybindings;
    keybindings::resolve(commands(), &overrides)
        .into_iter()
        .find(|binding| binding.command.id == id)?
        .keys
}

/// Binds tern's commands to their shortcuts as the settings say, in place
/// of the ones bound before. Bindings tern does not make, such as a text
/// field's, stay as they are.
pub fn apply(cx: &mut App) {
    let overrides = prefs::get(cx).keybindings;
    let ours: Vec<&'static str> = SHORTCUTS
        .iter()
        .map(|shortcut| (shortcut.action)().name())
        .collect();
    let mut bindings: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| !ours.contains(&binding.action().name()))
        .cloned()
        .collect();
    for (shortcut, binding) in SHORTCUTS
        .iter()
        .zip(keybindings::resolve(commands(), &overrides))
    {
        let Some(keys) = binding.keys else {
            continue;
        };
        let context = shortcut.command.context;
        // Unshifted Ctrl+letters go to the shell. The terminal also keeps
        // its own Ctrl+Shift+A and Ctrl+Shift+F over the app defaults.
        // Find explicitly passes the key on in the terminal. Its binding
        // must also match when a page's focused control has left the tree.
        let shell_key = shortcut.command.id != "chat.find"
            && keys.ctrl
            && !keys.cmd
            && !keys.alt
            && !keys.shift
            && keys.key.len() == 1
            && keys.key.as_bytes()[0].is_ascii_alphabetic();
        let keep_terminal_key = PRIMARY_IS_CONTROL
            && !binding.changed
            && (shell_key
                || matches!(
                    shortcut.command.id,
                    "composer.mode" | "projectSearch.toggle"
                ));
        let shell_context;
        let context = if keep_terminal_key {
            let terminal = tern_terminal_view::CONTEXT;
            let find = tern_terminal_view::FIND_CONTEXT;
            shell_context = match context {
                Some(context) => format!("({context}) && !{terminal} && !{find}"),
                None => format!("!{terminal} && !{find}"),
            };
            Some(shell_context.as_str())
        } else {
            context
        };
        let context = context.map(|context| {
            #[expect(
                clippy::expect_used,
                reason = "only built-in contexts and their terminal exclusions reach here, checked by shortcut_contexts_parse"
            )]
            let predicate = KeyBindingContextPredicate::parse(context).expect("valid shortcut context");
            Rc::new(predicate)
        });
        if let Ok(binding) = KeyBinding::load(
            &keys.unparse(),
            (shortcut.action)(),
            context,
            false,
            None,
            cx,
        ) {
            bindings.push(binding);
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
}

/// Keeps the user's shortcuts for the next launch, binds them now, and shows
/// them in the menus.
pub fn set(overrides: Overrides, cx: &mut App) {
    prefs::set_keybindings(overrides, cx);
    apply(cx);
    crate::set_menus(cx);
}

#[cfg(test)]
mod tests {
    use crate::FindInThread;
    use gpui_kit::{Keystroke, Modifiers, TestAppContext};
    use tern_l10n::Locale;
    use tern_shortcuts_view::keybindings::{self, Overrides};

    // Not a glob: gpui's own `test` would stand in for the standard one.
    use super::{SHORTCUTS, apply, commands, primary_modifier};

    #[test]
    fn defaults_and_gestures_use_the_desktops_primary_modifier() {
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        #[cfg(any(target_os = "linux", windows))]
        let (find, close_terminal, primary, secondary) =
            ("ctrl-f", "ctrl-shift-w", control, command);
        #[cfg(not(any(target_os = "linux", windows)))]
        let (find, close_terminal, primary, secondary) = ("cmd-f", "cmd-w", command, control);

        assert_eq!(primary_key!("f"), find);
        assert_eq!(primary_key!("w", "ctrl-shift-w"), close_terminal);
        assert!(primary_modifier(primary));
        assert!(!primary_modifier(secondary));
        assert!(!primary_modifier(Modifiers::default()));
    }

    #[gpui_kit::test]
    fn find_is_bound_when_no_control_has_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            apply(cx);
            let key = Keystroke::parse(primary_key!("f")).unwrap();
            let (bindings, _) = cx.key_bindings().borrow().bindings_for_input(&[key], &[]);
            assert!(
                bindings
                    .iter()
                    .any(|binding| binding.action().as_any().is::<FindInThread>())
            );
        });
    }

    #[gpui_kit::test]
    fn the_panel_closes_its_tab_only_in_the_panel(cx: &mut TestAppContext) {
        use gpui_kit::KeyContext;
        use tern_panel_view::tabs::{CONTEXT, ClosePanelTab};
        use tern_terminal_view::CloseTerminal;

        cx.update(|cx| {
            apply(cx);
            let key = Keystroke::parse(primary_key!("w")).unwrap();
            let first = |contexts: &[&str]| {
                let stack: Vec<KeyContext> = contexts
                    .iter()
                    .map(|context| KeyContext::parse(context).unwrap())
                    .collect();
                let (bindings, _) = cx
                    .key_bindings()
                    .borrow()
                    .bindings_for_input(std::slice::from_ref(&key), &stack);
                bindings
                    .first()
                    .map(|binding| binding.action().boxed_clone())
            };
            let workspace = crate::workspace::CONTEXT;
            assert!(first(&[workspace]).is_none());
            let in_panel = first(&[workspace, CONTEXT]).unwrap();
            assert!(in_panel.as_any().is::<ClosePanelTab>());
            // A terminal in the panel keeps the key: it closes the
            // terminal, or goes to its shell on Ctrl desktops.
            let in_terminal = first(&[workspace, CONTEXT, tern_terminal_view::CONTEXT]);
            if super::PRIMARY_IS_CONTROL {
                assert!(in_terminal.is_none());
            } else {
                assert!(in_terminal.unwrap().as_any().is::<CloseTerminal>());
            }
        });
    }

    #[gpui_kit::test]
    fn refresh_is_bound_only_in_a_file(cx: &mut TestAppContext) {
        use gpui_kit::KeyContext;
        use tern_conversation_view::file_panel::{self, RefreshFile};

        cx.update(|cx| {
            apply(cx);
            let key = Keystroke::parse(primary_key!("r")).unwrap();
            let bound = |context: &str| {
                let stack = [crate::workspace::CONTEXT, context]
                    .map(|context| KeyContext::parse(context).unwrap());
                let (bindings, _) = cx
                    .key_bindings()
                    .borrow()
                    .bindings_for_input(std::slice::from_ref(&key), &stack);
                bindings.first().map(|binding| binding.action().name())
            };
            let refresh = Some(gpui_kit::Action::name(&RefreshFile));
            assert_eq!(bound(file_panel::CONTEXT), refresh);
            // A terminal's shell searches its history with Ctrl-R, and a
            // browser tab reloads its page with the key itself.
            for other in [
                tern_terminal_view::CONTEXT,
                tern_preview_view::panel::CONTEXT,
                tern_panel_view::tabs::CONTEXT,
            ] {
                assert_eq!(bound(other), None, "{other}");
            }
        });
    }

    #[test]
    fn the_terminal_keeps_its_keys() {
        assert_eq!(keybindings::KEEPS_ITS_KEYS, [tern_terminal_view::CONTEXT]);
    }

    #[test]
    fn shortcut_contexts_parse() {
        let terminal = tern_terminal_view::CONTEXT;
        let find = tern_terminal_view::FIND_CONTEXT;
        for shortcut in SHORTCUTS {
            let exclusion = format!("!{terminal} && !{find}");
            let context = match shortcut.command.context {
                Some(context) => {
                    super::KeyBindingContextPredicate::parse(context).unwrap();
                    format!("({context}) && {exclusion}")
                }
                None => exclusion,
            };
            super::KeyBindingContextPredicate::parse(&context).unwrap();
        }
    }

    #[test]
    fn every_default_reads_and_none_conflict() {
        let bindings = keybindings::resolve(commands(), &Overrides::default());
        assert_eq!(
            bindings
                .iter()
                .map(|binding| binding.command.id)
                .collect::<Vec<_>>(),
            commands()
                .iter()
                .map(|command| command.id)
                .collect::<Vec<_>>()
        );
        for binding in &bindings {
            let command = binding.command;
            assert_eq!(
                command.default.is_some(),
                binding.keys.is_some(),
                "{} does not read",
                command.id
            );
            if let Some(keys) = &binding.keys {
                let taken = keybindings::conflicts(&bindings, command.id, keys);
                assert!(taken.is_empty(), "{} conflicts with {taken:?}", command.id);
            }
        }
    }

    // Not on macOS: its default shortcuts use Command, not Control.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn control_defaults_yield_to_saved_shortcuts() {
        let commands = commands();
        let defaults = keybindings::resolve(commands, &Overrides::default());
        let shortcut = |bindings: &[keybindings::Binding], id: &str| {
            bindings
                .iter()
                .find(|binding| binding.command.id == id)
                .and_then(|binding| binding.keys.as_ref())
                .map(keybindings::Keys::unparse)
        };
        assert_eq!(
            shortcut(&defaults, "commandPalette.toggle"),
            Some("ctrl-k".into())
        );

        let saved = serde_json::json!({
            "sidebar.toggle": "ctrl-k",
            "settings.open": "cmd-,",
            "chat.new": null,
        });
        let mut overrides = Overrides::read(Some(&saved), commands);
        assert_eq!(overrides.write(), saved);
        let bindings = keybindings::resolve(commands, &overrides);
        assert_eq!(shortcut(&bindings, "sidebar.toggle"), Some("ctrl-k".into()));
        assert_eq!(shortcut(&bindings, "commandPalette.toggle"), None);
        assert_eq!(shortcut(&bindings, "settings.open"), Some("cmd-,".into()));
        assert_eq!(shortcut(&bindings, "chat.new"), None);

        overrides.reset(commands, "sidebar.toggle", false).unwrap();
        let bindings = keybindings::resolve(commands, &overrides);
        assert_eq!(
            shortcut(&bindings, "commandPalette.toggle"),
            Some("ctrl-k".into())
        );
    }

    #[test]
    fn every_command_has_its_own_id_action_and_name() {
        for (index, shortcut) in SHORTCUTS.iter().enumerate() {
            let id = shortcut.command.id;
            assert!(
                SHORTCUTS[..index]
                    .iter()
                    .all(|other| other.command.id != id),
                "{id} is listed twice"
            );
            let action = (shortcut.action)().name();
            assert!(
                SHORTCUTS[..index]
                    .iter()
                    .all(|other| (other.action)().name() != action),
                "{action} is listed twice"
            );
            for locale in [Locale::English, Locale::Korean] {
                assert!(!shortcut.label(locale).is_empty());
            }
        }
    }
}
