#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app_nap;
mod backup;
mod claude_accounts;
mod crash_reports;
mod keymap;
mod l10n;
mod perf;
mod prefs;
mod settings_page;
// The app's second check builds tern-state as a module of the app, where rustc
// sees what nobody uses of it (docs/ci.md, "The app's second check").
mod pane_view;
#[cfg(not(feature = "split"))]
#[path = "../../state/src/lib.rs"]
mod state;
mod tooltips;
mod window_state;
mod workspace;

use gpui_kit::*;
use tern_composer_view::text::t as composer_text;
use tern_connections::saved;
use tern_conversation::file_links::{OpenHtmlWith, OpenWith};
use tern_core::Endpoint;
use tern_git_view::CopyPullRequestNumber;
use tern_git_view::text::t as git_text;
use tern_preview::links::OpenLinksWith;
use tern_protocol::server::ServerSettings;
use tern_search_view::text::t as search_text;
use tern_search_view::{ToggleCommandPalette, ToggleFilePicker};
use tern_sidebar_view::text::t as sidebar_text;
#[cfg(feature = "split")]
use tern_state as state;
use tern_terminal_view::ToggleTerminal;
use tern_ui::text;

use crate::prefs::{Appearance, Language, Prefs};
use crate::workspace::Workspace;

gpui_kit::actions!(
    tern,
    [
        /// Opens the application menu when the desktop has no native menu bar.
        ToggleAppMenu,
        /// Ends the app.
        Quit,
        /// Shows the settings in place of the workspace.
        OpenSettings,
        /// Leaves the settings for the workspace.
        CloseSettings,
        /// Stands for a menu item that cannot be used now. Nothing hears it.
        Unavailable,
        /// Shows the scheduled tasks in the settings.
        OpenScheduledTasks,
        /// Opens the form for a new scheduled task.
        NewScheduledTask,
        /// Shows the pull requests of every project in place of the
        /// conversation, or goes back from them.
        OpenPullRequests,
        /// Shows the issues of every project in place of the conversation,
        /// or goes back from them.
        OpenIssues,
        /// Shows the Usage page over the window, or closes it.
        OpenUsage,
        /// Shows the server's workflow runs, or goes back from them.
        OpenWorkflows,
        /// Opens a new thread in the project on screen.
        NewThread,
        /// Opens a new thread that belongs to no project.
        NewThreadWithoutProject,
        /// Opens the connect form to pair with one more server.
        AddServer,
        /// Moves focus to the thread search.
        FindThread,
        /// Finds text in the open thread's conversation.
        FindInThread,
        /// Opens the thread listed above the one on screen.
        PreviousThread,
        /// Opens the thread listed below the one on screen.
        NextThread,
        /// Hides or shows the sidebar.
        ToggleSidebar,
        /// Shows what the thread's runs changed beside it, or hides it.
        ToggleChanges,
        /// Floats the screen the thread shows, such as its device, over the
        /// conversation.
        FloatScreen,
        /// Searches the text of the files in the thread's folder beside it,
        /// or hides the search.
        ToggleProjectSearch,
        /// Shows the thread's pull request beside it, or hides it.
        TogglePullRequest,
        /// Shows the containers of the Docker engine on this Mac beside the
        /// thread, or hides them.
        ToggleDocker,
        /// Shows the server's devices beside the thread, or hides them. A
        /// server whose devices are not set up opens the setup first.
        ToggleDevices,
        /// Shows the stashes of the thread's folder beside it, or hides them.
        ToggleSourceControl,
        /// Asks for a message, then stashes the thread's working changes.
        StashChanges,
        /// Checks a pull request out and opens a new thread on it.
        OpenPullRequestInNewThread,
        /// Pins the thread on screen, or unpins it.
        TogglePin,
        /// Asks the server for a title that fits the thread on screen.
        RegenerateTitle,
        /// Asks for a new title for the thread selected in the sidebar.
        RenameThread,
        /// Settles the thread on screen and opens the next, or unsettles it.
        ToggleSettle,
        /// Sends the next queued message into the run under way.
        SteerQueued,
        /// Edits the last queued message in the composer.
        EditQueued,
        /// Undoes the latest settle, snooze, unpin or archive.
        UndoThreadAction,
        /// Opens the model picker of the thread on screen, or closes it.
        ToggleModelPicker,
        /// Opens the permissions picker of the thread on screen, or closes it.
        ToggleModePicker,
        /// Opens the workspace picker of the new thread on screen, or closes it.
        ToggleWorkspacePicker,
        /// Opens the branch picker of the new thread on screen, or closes it.
        ToggleBranchPicker,
        /// Starts the new thread on screen in the worktree of the project's latest thread.
        UsePreviousWorktree,
        /// Turns the server's guesses at the next prompt on or off.
        ToggleSuggestions,
        /// Sends what the composer holds the other way during a run: queued
        /// when the setting steers, a steer when it queues.
        SendAlternate,
        /// Opens files named in the conversation in tern's viewer.
        OpenFilesInTern,
        /// Opens files named in the conversation in the app macOS picks.
        OpenFilesWithDefaultApp,
        /// Shows files named in the conversation in Finder.
        OpenFilesInFinder,
        /// Opens files named in the conversation in the default browser.
        OpenFilesInBrowser,
        /// Opens HTML files named in the conversation in a browser tab of the panel.
        OpenHtmlFilesInTern,
        /// Opens HTML files named in the conversation in the default browser.
        OpenHtmlFilesInBrowser,
        /// Opens web links in the conversation in a browser tab of the panel.
        OpenLinksInTern,
        /// Opens web links in the conversation in the default browser.
        OpenLinksInBrowser,
        /// Draws tern light or dark as macOS is set.
        AppearanceSystem,
        /// Draws tern light.
        AppearanceLight,
        /// Draws tern dark.
        AppearanceDark,
        /// Shows tern in the language macOS prefers.
        LanguageSystem,
        /// Shows tern in English.
        LanguageEnglish,
        /// Shows tern in Korean.
        LanguageKorean,
        /// Turns notifications of threads that finish or need the user on or off.
        ToggleNotifications,
        /// Opens or closes the thread panel, with the thread's session in one place.
        ToggleThreadPanel,
    ]
);

/// The servers to connect to: those tern paired with, and for development
/// one named in the environment, which goes first, shows first and is not
/// saved.
fn servers() -> saved::Saved {
    let from_env = || {
        Some(Endpoint {
            origin: std::env::var("TERN_SERVER").ok()?,
            bearer_token: std::env::var("TERN_TOKEN").ok()?,
        })
    };
    let mut saved = saved::load();
    if let Some(endpoint) = from_env() {
        saved
            .endpoints
            .retain(|saved| saved.origin != endpoint.origin);
        saved.active = Some(endpoint.origin.clone());
        saved.endpoints.insert(0, endpoint);
    }
    saved
}

/// What the menu bar shows of the server on screen, which the window says. The menus are also
/// made again where no window is at hand, as the shortcuts change.
#[derive(Default, Clone, Copy)]
struct OfServer {
    /// Whether it suggests the next prompt, once it said so.
    suggestions: Option<bool>,
    workflows: bool,
}

impl Global for OfServer {}

/// Has the menu bar show `settings`, those of the server on screen.
pub(crate) fn set_server_menus(settings: Option<&ServerSettings>, cx: &mut App) {
    cx.set_global(OfServer {
        suggestions: settings.map(|settings| settings.prompt_suggestions_enabled),
        workflows: settings_page::given::runs_workflows(settings),
    });
    set_menus(cx);
}

/// The menu bar, with the settings it shows checked as they are now.
pub(crate) fn set_menus(cx: &mut App) {
    let Prefs {
        open_files_with: open_with,
        open_html_files_with,
        open_links_with,
        appearance,
        language,
        notification_mode,
        ..
    } = prefs::get(cx);
    let t = l10n::t(cx);
    let look =
        |label: &'static str, action: Box<dyn Action>, choice: Appearance| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: appearance == choice,
            disabled: false,
        };
    let speak = |label: &'static str, action: Box<dyn Action>, choice: Language| MenuItem::Action {
        name: label.into(),
        action,
        os_action: None,
        checked: language == choice,
        disabled: false,
    };
    // Unknown until the server sends its settings.
    let OfServer {
        suggestions,
        workflows,
    } = cx.try_global().copied().unwrap_or_default();
    let choice =
        |label: &'static str, action: Box<dyn Action>, choice: OpenWith| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: open_with == choice,
            disabled: false,
        };
    let html =
        |label: &'static str, action: Box<dyn Action>, choice: OpenHtmlWith| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: open_html_files_with == choice,
            disabled: false,
        };
    let workflows = workflows.then(|| {
        let title = tern_scheduled_view::workflows::text::t(cx).title;
        MenuItem::action(title, OpenWorkflows)
    });
    // Without a browser tab in the panel, links open only in the browser.
    let link =
        |label: &'static str, action: Box<dyn Action>, choice: OpenLinksWith| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: open_links_with == choice,
            disabled: choice == OpenLinksWith::Tern && !tern_preview_view::host::SUPPORTED,
        };
    let mut menus = [
        Menu::new("tern").items([
            MenuItem::action(t.menu_settings, OpenSettings),
            MenuItem::separator(),
            MenuItem::action(t.menu_quit, Quit),
        ]),
        Menu::new(t.menu_file).items([
            MenuItem::action(t.menu_new_thread, NewThread),
            MenuItem::action(t.menu_new_thread_without_project, NewThreadWithoutProject),
            MenuItem::separator(),
            MenuItem::action(t.menu_add_server, AddServer),
        ]),
        Menu::new(t.menu_edit).items([
            MenuItem::action(sidebar_text(cx).undo_thread_action, UndoThreadAction),
            MenuItem::separator(),
            MenuItem::action(
                tern_conversation_view::text::t(cx).menu_find_in_thread,
                FindInThread,
            ),
            MenuItem::action(sidebar_text(cx).menu_find_thread, FindThread),
            MenuItem::action(search_text(cx).menu_find_in_project, ToggleProjectSearch),
        ]),
        Menu::new(t.menu_view).items([
            MenuItem::action(search_text(cx).menu_command_palette, ToggleCommandPalette),
            MenuItem::separator(),
            MenuItem::action(sidebar_text(cx).toggle_sidebar, ToggleSidebar),
            MenuItem::action(git_text(cx).changes, ToggleChanges),
            MenuItem::action(git_text(cx).pull_request, TogglePullRequest),
            MenuItem::action(git_text(cx).source_control, ToggleSourceControl),
            MenuItem::action(tern_docker_view::text::t(cx).docker, ToggleDocker),
            MenuItem::action(tern_devices_view::text::t(cx).devices.menu, ToggleDevices),
            MenuItem::action(tern_terminal_view::text::t(cx).terminal, ToggleTerminal),
            MenuItem::action(t.thread_panel, ToggleThreadPanel),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new(t.menu_appearance).items([
                look(
                    t.appearance_system,
                    Box::new(AppearanceSystem),
                    Appearance::System,
                ),
                look(
                    t.appearance_light,
                    Box::new(AppearanceLight),
                    Appearance::Light,
                ),
                look(
                    t.appearance_dark,
                    Box::new(AppearanceDark),
                    Appearance::Dark,
                ),
            ])),
            // Each language goes by its own name, so it reads in any language.
            MenuItem::submenu(Menu::new(t.menu_language).items([
                speak(
                    t.language_system,
                    Box::new(LanguageSystem),
                    Language::System,
                ),
                speak("English", Box::new(LanguageEnglish), Language::English),
                speak("한국어", Box::new(LanguageKorean), Language::Korean),
            ])),
            MenuItem::submenu(Menu::new(t.menu_open_files).items([
                choice(t.open_in_tern, Box::new(OpenFilesInTern), OpenWith::Tern),
                choice(
                    t.open_with_their_app,
                    Box::new(OpenFilesWithDefaultApp),
                    OpenWith::DefaultApp,
                ),
                choice(
                    t.open_in_finder,
                    Box::new(OpenFilesInFinder),
                    OpenWith::Finder,
                ),
                choice(
                    t.open_in_browser,
                    Box::new(OpenFilesInBrowser),
                    OpenWith::Browser,
                ),
            ])),
            MenuItem::submenu(Menu::new(t.menu_open_html_files).items([
                html(
                    t.open_in_tern,
                    Box::new(OpenHtmlFilesInTern),
                    OpenHtmlWith::Tern,
                ),
                html(
                    t.open_in_default_browser,
                    Box::new(OpenHtmlFilesInBrowser),
                    OpenHtmlWith::Browser,
                ),
            ])),
            MenuItem::submenu(Menu::new(t.menu_open_links).items([
                link(
                    t.open_in_tern,
                    Box::new(OpenLinksInTern),
                    OpenLinksWith::Tern,
                ),
                link(
                    t.open_in_default_browser,
                    Box::new(OpenLinksInBrowser),
                    OpenLinksWith::Browser,
                ),
            ])),
            MenuItem::separator(),
            MenuItem::Action {
                name: tern_notifications_view::text::t(cx).notify_menu.into(),
                action: Box::new(ToggleNotifications),
                os_action: None,
                checked: notification_mode.has_notifications(),
                disabled: false,
            },
        ]),
        Menu::new(t.menu_go).items(
            [
                MenuItem::action(sidebar_text(cx).previous_thread, PreviousThread),
                MenuItem::action(sidebar_text(cx).next_thread, NextThread),
                MenuItem::separator(),
                MenuItem::action(search_text(cx).menu_go_to_file, ToggleFilePicker),
                MenuItem::separator(),
                MenuItem::action(
                    tern_listings_view::text::t(cx).pull_requests,
                    OpenPullRequests,
                ),
                MenuItem::action(tern_listings_view::text::t(cx).issues, OpenIssues),
                MenuItem::action(tern_usage_view::text::t(cx).usage, OpenUsage),
            ]
            .into_iter()
            .chain(workflows),
        ),
        Menu::new(t.menu_thread).items([
            MenuItem::action(sidebar_text(cx).pin_or_unpin, TogglePin),
            MenuItem::action(sidebar_text(cx).settle_or_unsettle, ToggleSettle),
            MenuItem::action(sidebar_text(cx).regenerate_title, RegenerateTitle),
            MenuItem::action(composer_text(cx).send_next_queued, SteerQueued),
            MenuItem::separator(),
            MenuItem::action(t.choose_model, ToggleModelPicker),
            MenuItem::action(t.choose_permissions, ToggleModePicker),
            MenuItem::action(git_text(cx).choose_workspace, ToggleWorkspacePicker),
            MenuItem::action(git_text(cx).choose_branch, ToggleBranchPicker),
            MenuItem::action(git_text(cx).use_previous_worktree, UsePreviousWorktree),
            MenuItem::separator(),
            MenuItem::action(
                git_text(cx).checkout_pull_request,
                OpenPullRequestInNewThread,
            ),
            MenuItem::action(git_text(cx).copy_pull_request_number, CopyPullRequestNumber),
            MenuItem::separator(),
            MenuItem::Action {
                name: composer_text(cx).suggest_next_prompt.into(),
                action: Box::new(ToggleSuggestions),
                os_action: None,
                checked: suggestions == Some(true),
                disabled: suggestions.is_none(),
            },
        ]),
    ];
    if workspace::is_locked(cx) {
        for menu in &mut menus {
            turn_off(menu);
        }
    }
    cx.set_menus(menus);
}

/// Whether `action` still works from the menus while tern is held to its start
/// screen: the settings, which show how to let it go, how tern looks and the
/// language it speaks, which take no server, and quitting.
fn works_without_node(action: &dyn Action) -> bool {
    let works: [&dyn Action; 8] = [
        &OpenSettings,
        &AppearanceSystem,
        &AppearanceLight,
        &AppearanceDark,
        &LanguageSystem,
        &LanguageEnglish,
        &LanguageKorean,
        &Quit,
    ];
    works.into_iter().any(|works| works.partial_eq(action))
}

/// Grays out `menu` while tern is held to its start screen, but for what
/// [`works_without_node`], and says whether anything in it is left to use.
fn turn_off(menu: &mut Menu) -> bool {
    let mut works = false;
    for item in &mut menu.items {
        works |= match item {
            MenuItem::Action {
                action, disabled, ..
            } => {
                if !works_without_node(action.as_ref()) {
                    // macOS goes by whether anything hears the item's action,
                    // not by `disabled`, and `main` always hears some.
                    *action = Box::new(Unavailable);
                    *disabled = true;
                }
                !*disabled
            }
            MenuItem::Submenu(submenu) => {
                submenu.disabled = !turn_off(submenu);
                !submenu.disabled
            }
            MenuItem::Separator | MenuItem::SystemMenu(_) => false,
        };
    }
    works
}

/// Hears `A` wherever the focus is, unless tern is held to its start screen,
/// where a shortcut does no more than the menu item it stands for.
fn unless_locked<A: Action>(cx: &mut App, listener: impl Fn(&A, &mut App) + 'static) {
    cx.on_action(move |action: &A, cx| {
        if !workspace::is_locked(cx) {
            listener(action, cx);
        }
    });
}

/// Hears the menu's choices of how tern looks and the language it speaks, also
/// while tern is held to its start screen.
fn hear_appearance_and_language(cx: &mut App) {
    let look = |choice: Appearance| {
        move |cx: &mut App| {
            prefs::set_appearance(choice, cx);
            set_menus(cx);
        }
    };
    let system = look(Appearance::System);
    cx.on_action(move |_: &AppearanceSystem, cx| system(cx));
    let light = look(Appearance::Light);
    cx.on_action(move |_: &AppearanceLight, cx| light(cx));
    let dark = look(Appearance::Dark);
    cx.on_action(move |_: &AppearanceDark, cx| dark(cx));
    // The windows redraw in the new language as they see the setting change.
    let speak = |choice: Language| {
        move |cx: &mut App| {
            prefs::set_language(choice, cx);
            set_menus(cx);
        }
    };
    let system_language = speak(Language::System);
    cx.on_action(move |_: &LanguageSystem, cx| system_language(cx));
    let english = speak(Language::English);
    cx.on_action(move |_: &LanguageEnglish, cx| english(cx));
    let korean = speak(Language::Korean);
    cx.on_action(move |_: &LanguageKorean, cx| korean(cx));
}

/// The window with the workspace in it, where the settings open.
struct MainWindow(AnyWindowHandle);

impl Global for MainWindow {}

/// Shows the settings in the main window, unless they are already shown.
fn open_settings(cx: &mut App) {
    let (Some(MainWindow(window)), Some(workspace::Links(workspace))) = (
        cx.try_global::<MainWindow>(),
        cx.try_global::<workspace::Links>(),
    ) else {
        return;
    };
    let (window, workspace) = (*window, workspace.clone());
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_settings(window, cx))
    });
}

/// Shows the scheduled tasks in the settings, with the form for a new one
/// when `new` says so.
fn open_scheduled_tasks(new: bool, cx: &mut App) {
    let (Some(MainWindow(window)), Some(workspace::Links(workspace))) = (
        cx.try_global::<MainWindow>(),
        cx.try_global::<workspace::Links>(),
    ) else {
        return;
    };
    let (window, workspace) = (*window, workspace.clone());
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_scheduled_tasks(new, window, cx)
        })
    });
}

/// The workspace normally sees Find on the focus path. An open page can
/// still take it after a focused control leaves the tree.
fn find_without_workspace_focus(cx: &mut App) {
    let (Some(MainWindow(window)), Some(workspace::Links(workspace))) = (
        cx.try_global::<MainWindow>(),
        cx.try_global::<workspace::Links>(),
    ) else {
        return;
    };
    if cx.active_window() != Some(*window) {
        return;
    }
    let (window, workspace) = (*window, workspace.clone());
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, cx| {
        if window
            .context_stack()
            .iter()
            .any(|context| context.contains(workspace::CONTEXT))
        {
            return;
        }
        let _ = workspace.update(cx, |workspace, cx| workspace.find_on_open_page(window, cx));
    });
}

/// Brings tern forward on what a clicked notification is about.
fn open_clicked(click: tern_notifications_view::notify::Click, cx: &mut App) {
    let open = |cx: &mut App| {
        let Some(workspace::Links(workspace)) = cx.try_global::<workspace::Links>() else {
            return false;
        };
        workspace
            .clone()
            .update(cx, |workspace, cx| workspace.open_notified(&click.key, cx))
            .unwrap_or(false)
    };
    // Linux and Windows invalidate dismissed banners. Resolve the click
    // before focusing the window, since focus can retire the visible alert.
    let open_before_focus = cfg!(any(target_os = "linux", windows));
    if open_before_focus && (!click.is_current() || !open(cx)) {
        return;
    }
    cx.activate(true);
    if let Some(&MainWindow(window)) = cx.try_global::<MainWindow>() {
        #[expect(
            clippy::disallowed_methods,
            reason = "a click on a notification comes outside every update"
        )]
        let _ = window.update(cx, |_, window, _| click.activate(window));
    }
    if !open_before_focus {
        open(cx);
    }
}

fn open_toast(key: &str, cx: &mut App) {
    let Some(&MainWindow(window)) = cx.try_global::<MainWindow>() else {
        return;
    };
    let Some(workspace::Links(workspace)) = cx.try_global::<workspace::Links>() else {
        return;
    };
    let workspace = workspace.clone();
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, cx| {
        let _ = workspace.update(cx, |workspace, cx| workspace.open_toast(key, window, cx));
    });
}

#[cfg(target_os = "linux")]
const LINUX_APP_ID: &str = "io.github.terndotdev.tern";

fn main() -> std::process::ExitCode {
    let status = std::rc::Rc::new(std::cell::Cell::new(std::process::ExitCode::SUCCESS));
    let launch = status.clone();
    perf::init();
    let run = crash_reports::begin();
    // From here on tern reads what an import replaces.
    let taken = backup::take_in_import();
    let servers = servers();
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            tern_notifications_view::toast::install(open_toast, cx);
            tooltips::install(cx);
            cx.on_action(|_: &Quit, cx| workspace::quit_when_saved(cx));
            // Heard wherever focus is. Deferred, because a shortcut runs while
            // its window is borrowed, and the settings open in that window.
            cx.on_action(|_: &OpenSettings, cx| cx.defer(open_settings));
            unless_locked(cx, |_: &FindInThread, cx| {
                cx.propagate();
                cx.defer(find_without_workspace_focus);
            });
            unless_locked(cx, |_: &OpenScheduledTasks, cx| {
                cx.defer(|cx| open_scheduled_tasks(false, cx))
            });
            unless_locked(cx, |_: &NewScheduledTask, cx| {
                cx.defer(|cx| open_scheduled_tasks(true, cx))
            });
            prefs::install(prefs::load(), cx);
            tern_terminal_view::terminal_view::init(cx);
            tern_preview_view::settings::init(cx);
            tern_preview_view::panel::init(cx);
            tern_devices_view::device_panel::init(cx);
            #[cfg(target_os = "linux")]
            cx.set_global(tern_preview_view::panel::LinuxAppId(LINUX_APP_ID));
            pane_view::init(cx);
            tern_providers_view::model_picker::init(cx);
            keymap::apply(cx);
            tern_notifications_view::mutes::load(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            let choose = |choice: OpenWith| {
                move |cx: &mut App| {
                    prefs::set_open_files_with(choice, cx);
                    set_menus(cx);
                }
            };
            let tern = choose(OpenWith::Tern);
            unless_locked(cx, move |_: &OpenFilesInTern, cx| tern(cx));
            let default_app = choose(OpenWith::DefaultApp);
            unless_locked(cx, move |_: &OpenFilesWithDefaultApp, cx| default_app(cx));
            let finder = choose(OpenWith::Finder);
            unless_locked(cx, move |_: &OpenFilesInFinder, cx| finder(cx));
            let browser = choose(OpenWith::Browser);
            unless_locked(cx, move |_: &OpenFilesInBrowser, cx| browser(cx));
            let open_html = |choice: OpenHtmlWith| {
                move |cx: &mut App| {
                    prefs::set_open_html_files_with(choice, cx);
                    set_menus(cx);
                }
            };
            let html_in_tern = open_html(OpenHtmlWith::Tern);
            unless_locked(cx, move |_: &OpenHtmlFilesInTern, cx| html_in_tern(cx));
            let html_in_browser = open_html(OpenHtmlWith::Browser);
            unless_locked(cx, move |_: &OpenHtmlFilesInBrowser, cx| {
                html_in_browser(cx)
            });
            let open_links = |choice: OpenLinksWith| {
                move |cx: &mut App| {
                    prefs::set_open_links_with(choice, cx);
                    set_menus(cx);
                }
            };
            let links_in_tern = open_links(OpenLinksWith::Tern);
            unless_locked(cx, move |_: &OpenLinksInTern, cx| links_in_tern(cx));
            let links_in_browser = open_links(OpenLinksWith::Browser);
            unless_locked(cx, move |_: &OpenLinksInBrowser, cx| links_in_browser(cx));
            hear_appearance_and_language(cx);
            unless_locked(cx, |_: &ToggleNotifications, cx| {
                let mode = prefs::get(cx).notification_mode;
                let mode = mode.with_notifications(!mode.has_notifications());
                prefs::set_notification_mode(mode, cx);
                set_menus(cx);
            });
            tern_notifications_view::notify::refresh_permission(cx);
            // Set while the app launches, so the click that launched it is heard.
            if let Some(mut clicks) = tern_notifications_view::notify::start(cx) {
                cx.spawn(async move |cx| {
                    while let Some(click) = clicks.recv().await {
                        cx.update(|cx| open_clicked(click, cx));
                    }
                })
                .detach();
            }
            set_menus(cx);
            tern_updater_view::updater::init(workspace::update_when_saved, cx);
            crash_reports::install(run, cx);
            // tern's server stops with it, after the last file edits.
            cx.on_app_quit(|cx| {
                workspace::finish_file_saves(cx);
                workspace::finish_fronts(cx);
                crash_reports::end(cx);
                async {}
            })
            .detach();
            // Closing the main window ends the app, as on other desktop
            // clients, along with a screen opened in a window of its own.
            cx.on_window_closed(|cx, _| {
                let main_open = cx
                    .try_global::<MainWindow>()
                    .is_none_or(|MainWindow(main)| {
                        cx.windows()
                            .iter()
                            .any(|window| window.window_id() == main.window_id())
                    });
                if cx.windows().is_empty() || !main_open {
                    cx.quit();
                }
            })
            .detach();

            let fallback = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            // Opens as it was left, full screen, maximized or windowed.
            let (window_bounds, display_id) = window_state::restore(fallback, cx);
            // The app draws its own top bar beside the traffic lights.
            let (x, y) = tern_panel_view::top_bar::TRAFFIC_LIGHT_POSITION;
            let options = WindowOptions {
                #[cfg(target_os = "linux")]
                app_id: Some(LINUX_APP_ID.into()),
                #[cfg(target_os = "linux")]
                window_decorations: Some(gpui_kit::WindowDecorations::Client),
                window_bounds: Some(window_bounds),
                display_id,
                // The traffic lights sit centered in the taller top bar.
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(x), px(y))),
                    ..gpui_kit::component::TitleBar::title_bar_options()
                }),
                ..gpui_kit::component::TitleBar::window_options()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                prefs::apply_appearance(Some(window), cx);
                // Follows macOS when it turns light or dark, if set to.
                window
                    .observe_window_appearance(|window, cx| {
                        if prefs::get(cx).appearance == Appearance::System {
                            prefs::apply_appearance(Some(window), cx);
                        }
                    })
                    .detach();
                // Closing it quits, once the files the user edited are saved.
                window.on_window_should_close(cx, |_, cx| workspace::close_when_saved(cx));
                let workspace = cx.new(|cx| Workspace::new(servers, window, cx));
                workspace.update(cx, |workspace, cx| {
                    window_state::track(window, cx);
                    workspace.follow_requests(window, cx);
                });
                cx.set_global(workspace::Links(workspace.downgrade()));
                crash_reports::follow(&workspace, cx);
                workspace
            });
            let Ok((main_window, _)) = opened else {
                eprintln!("{}", l10n::t(cx).window_failed);
                launch.set(std::process::ExitCode::FAILURE);
                // On Linux the event loop starts after this callback and
                // resets an earlier quit signal. Quit on its first turn.
                cx.spawn(async move |cx| cx.update(|cx| cx.quit())).detach();
                return;
            };
            cx.set_global(MainWindow(main_window));
            if let Some(taken) = taken {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the window has opened, and nothing updates it yet"
                )]
                let _ = main_window.update(cx, |_, window, cx| {
                    backup::show_taken_in(taken, window, cx);
                });
            }
            tern_notifications_view::toast::set_main_window(main_window, cx);
            cx.activate(true);
        });
    status.get()
}

#[cfg(test)]
mod tests {
    // Not all of `super`, whose `gpui_kit::*` has a `test` of its own.
    use super::{
        AppearanceDark, LanguageKorean, Menu, MenuItem, NewThread, OpenFilesInTern, OpenSettings,
        Quit, Unavailable, turn_off,
    };

    /// The names of the items in `menu` that can be used, and of the submenus
    /// that open.
    fn working(menu: &Menu) -> Vec<&str> {
        let mut names = Vec::new();
        for item in &menu.items {
            match item {
                MenuItem::Action {
                    name,
                    action,
                    disabled: false,
                    ..
                } if !action.partial_eq(&Unavailable) => names.push(name.as_ref()),
                MenuItem::Submenu(submenu) => {
                    names.extend((!submenu.disabled).then_some(submenu.name.as_ref()));
                    names.extend(working(submenu));
                }
                _ => {}
            }
        }
        names
    }

    #[test]
    fn the_menus_keep_the_settings_the_appearance_and_the_language_without_node() {
        let submenu = |name: &'static str, item| MenuItem::submenu(Menu::new(name).items([item]));
        let mut dark = MenuItem::action("Dark", AppearanceDark);
        if let MenuItem::Action { checked, .. } = &mut dark {
            *checked = true;
        }
        let mut menu = Menu::new("Menu").items([
            MenuItem::action("Settings", OpenSettings),
            MenuItem::action("New thread", NewThread),
            submenu("Appearance", dark),
            submenu("Language", MenuItem::action("Korean", LanguageKorean)),
            submenu("Open files", MenuItem::action("In tern", OpenFilesInTern)),
            MenuItem::action("Quit", Quit),
        ]);
        assert_eq!(working(&menu).len(), 9);
        turn_off(&mut menu);
        assert_eq!(
            working(&menu),
            [
                "Settings",
                "Appearance",
                "Dark",
                "Language",
                "Korean",
                "Quit"
            ]
        );
        // The choice in use keeps its mark.
        assert!(menu.items.iter().any(|item| matches!(
            item,
            MenuItem::Submenu(submenu)
                if matches!(submenu.items[0], MenuItem::Action { checked: true, .. })
        )));
    }
}
