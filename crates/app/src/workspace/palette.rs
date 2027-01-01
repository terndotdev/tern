//! What the command palette lists and does, and the file picker's folder:
//! the workspace is the palette's host. The pickers themselves are in
//! `tern_search_view::palette`.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_backend::Backend;
use tern_conversation::file_links::OpenHtmlWith;
use tern_preview::links::OpenLinksWith;
use tern_search_view::palette::{self as pickers, Host, PaletteCommand, PickerTarget};
use tern_search_view::text::t as search_text;

use super::*;
use crate::prefs::{Appearance, Language};
use crate::{
    AppearanceDark, AppearanceLight, AppearanceSystem, LanguageEnglish, LanguageKorean,
    LanguageSystem, NewScheduledTask, OpenFilesInBrowser, OpenFilesInFinder, OpenFilesInTern,
    OpenFilesWithDefaultApp, OpenHtmlFilesInBrowser, OpenHtmlFilesInTern, OpenIssues,
    OpenLinksInBrowser, OpenLinksInTern, OpenPullRequests, OpenScheduledTasks, OpenSettings,
    OpenUsage, OpenWorkflows, Quit, ToggleNotifications, ToggleThreadPanel,
};

/// The commands that do something for what is on screen, in the menu bar's
/// order.
fn commands(workspace: &Workspace, cx: &App) -> Vec<PaletteCommand> {
    let t = t(cx);
    let prefs = prefs::get(cx);
    let thread = workspace.selected_thread().is_some();
    let draft = workspace.state.draft().is_some();
    let suggestions = cx
        .try_global::<ServerSettingsShown>()
        .and_then(|shown| shown.0.as_ref())
        .map(|settings| settings.prompt_suggestions_enabled);
    let command = |label: &str, keyword: &'static str, action: Box<dyn Action>| PaletteCommand {
        label: label.to_owned().into(),
        keyword,
        action,
        checked: false,
    };
    let choice = |menu: &str, label: &str, action: Box<dyn Action>, checked: bool| PaletteCommand {
        label: format!("{menu}: {label}").into(),
        keyword: t.menu_view,
        action,
        checked,
    };
    let mut commands = vec![
        command(t.menu_new_thread, t.menu_file, Box::new(NewThread)),
        command(t.menu_add_server, t.menu_file, Box::new(AddServer)),
        command(
            search_text(cx).menu_go_to_file,
            t.menu_go,
            Box::new(ToggleFilePicker),
        ),
        command(
            tern_listings_view::text::t(cx).open_pull_requests,
            t.menu_go,
            Box::new(OpenPullRequests),
        ),
        command(
            tern_listings_view::text::t(cx).open_issues,
            t.menu_go,
            Box::new(OpenIssues),
        ),
        command(
            tern_usage_view::text::t(cx).open_usage,
            t.menu_go,
            Box::new(OpenUsage),
        ),
    ];
    if workspace.offers_no_project() {
        let label = t.menu_new_thread_without_project;
        let without = command(label, t.menu_file, Box::new(NewThreadWithoutProject));
        commands.insert(1, without);
    }
    if workflows::are_on(cx) {
        commands.push(PaletteCommand {
            keyword: workflows_text(cx).palette_keywords,
            ..command(
                workflows_text(cx).palette_open,
                t.menu_go,
                Box::new(OpenWorkflows),
            )
        });
    }
    commands.extend([
        command(
            sidebar_text(cx).undo_thread_action,
            t.menu_edit,
            Box::new(UndoThreadAction),
        ),
        command(
            tern_conversation_view::text::t(cx).menu_find_in_thread,
            t.menu_edit,
            Box::new(FindInThread),
        ),
        command(
            sidebar_text(cx).menu_find_thread,
            t.menu_edit,
            Box::new(FindThread),
        ),
        command(
            search_text(cx).menu_find_in_project,
            t.menu_edit,
            Box::new(ToggleProjectSearch),
        ),
        command(
            sidebar_text(cx).toggle_sidebar,
            t.menu_view,
            Box::new(ToggleSidebar),
        ),
        command(
            git_text(cx).toggle_changes,
            t.menu_view,
            Box::new(ToggleChanges),
        ),
        command(
            git_text(cx).toggle_pull_request,
            t.menu_view,
            Box::new(TogglePullRequest),
        ),
        command(
            git_text(cx).toggle_source_control,
            t.menu_view,
            Box::new(ToggleSourceControl),
        ),
        command(
            tern_docker_view::text::t(cx).toggle_docker,
            t.menu_view,
            Box::new(ToggleDocker),
        ),
        command(
            tern_devices_view::text::t(cx).devices.toggle,
            t.menu_view,
            Box::new(ToggleDevices),
        ),
        command(
            tern_terminal_view::text::t(cx).toggle_terminal,
            t.menu_view,
            Box::new(ToggleTerminal),
        ),
        command(
            tern_terminal_view::text::t(cx).new_terminal,
            tern_terminal_view::text::t(cx).terminal,
            Box::new(NewTerminal),
        ),
        command(
            t.toggle_thread_panel,
            t.menu_view,
            Box::new(ToggleThreadPanel),
        ),
    ]);
    if workspace.floatable(cx).is_some() {
        commands.push(command(
            tern_devices_view::text::t(cx).float_screen,
            t.menu_view,
            Box::new(FloatScreen),
        ));
    }
    #[cfg(target_os = "macos")]
    commands.push(command(
        tern_devices_view::text::t(cx).mac_app.toggle,
        t.menu_view,
        Box::new(tern_devices_view::mac_app_panel::ToggleMacApp),
    ));
    let appearance = t.menu_appearance;
    commands.extend([
        choice(
            appearance,
            t.appearance_system,
            Box::new(AppearanceSystem),
            prefs.appearance == Appearance::System,
        ),
        choice(
            appearance,
            t.appearance_light,
            Box::new(AppearanceLight),
            prefs.appearance == Appearance::Light,
        ),
        choice(
            appearance,
            t.appearance_dark,
            Box::new(AppearanceDark),
            prefs.appearance == Appearance::Dark,
        ),
    ]);
    let language = t.menu_language;
    commands.extend([
        choice(
            language,
            t.language_system,
            Box::new(LanguageSystem),
            prefs.language == Language::System,
        ),
        // Each language goes by its own name, as in the menu.
        choice(
            language,
            "English",
            Box::new(LanguageEnglish),
            prefs.language == Language::English,
        ),
        choice(
            language,
            "한국어",
            Box::new(LanguageKorean),
            prefs.language == Language::Korean,
        ),
    ]);
    let open = t.menu_open_files;
    let open_with = prefs.open_files_with;
    commands.extend([
        choice(
            open,
            t.open_in_tern,
            Box::new(OpenFilesInTern),
            open_with == OpenWith::Tern,
        ),
        choice(
            open,
            t.open_with_their_app,
            Box::new(OpenFilesWithDefaultApp),
            open_with == OpenWith::DefaultApp,
        ),
        choice(
            open,
            t.open_in_finder,
            Box::new(OpenFilesInFinder),
            open_with == OpenWith::Finder,
        ),
        choice(
            open,
            t.open_in_browser,
            Box::new(OpenFilesInBrowser),
            open_with == OpenWith::Browser,
        ),
    ]);
    let open = t.menu_open_html_files;
    let open_with = prefs.open_html_files_with;
    commands.extend([
        choice(
            open,
            t.open_in_tern,
            Box::new(OpenHtmlFilesInTern),
            open_with == OpenHtmlWith::Tern,
        ),
        choice(
            open,
            t.open_in_default_browser,
            Box::new(OpenHtmlFilesInBrowser),
            open_with == OpenHtmlWith::Browser,
        ),
    ]);
    // Only a platform with a browser tab has a choice to make.
    if tern_preview_view::host::SUPPORTED {
        let open = t.menu_open_links;
        let open_with = prefs.open_links_with;
        commands.extend([
            choice(
                open,
                t.open_in_tern,
                Box::new(OpenLinksInTern),
                open_with == OpenLinksWith::Tern,
            ),
            choice(
                open,
                t.open_in_default_browser,
                Box::new(OpenLinksInBrowser),
                open_with == OpenLinksWith::Browser,
            ),
        ]);
    }
    commands.push(PaletteCommand {
        checked: prefs.notification_mode.has_notifications(),
        ..command(
            tern_notifications_view::text::t(cx).notify_menu,
            t.menu_view,
            Box::new(ToggleNotifications),
        )
    });
    commands.push(command(
        sidebar_text(cx).previous_thread,
        t.menu_go,
        Box::new(PreviousThread),
    ));
    commands.push(command(
        sidebar_text(cx).next_thread,
        t.menu_go,
        Box::new(NextThread),
    ));
    if thread {
        commands.extend([
            command(
                sidebar_text(cx).pin_or_unpin,
                t.menu_thread,
                Box::new(TogglePin),
            ),
            command(
                sidebar_text(cx).settle_or_unsettle,
                t.menu_thread,
                Box::new(ToggleSettle),
            ),
            command(
                sidebar_text(cx).regenerate_title,
                t.menu_thread,
                Box::new(RegenerateTitle),
            ),
            command(
                tern_composer_view::text::t(cx).send_next_queued,
                t.menu_thread,
                Box::new(SteerQueued),
            ),
        ]);
        // Stashing runs the local git, so it is offered only for a server
        // on this Mac.
        if workspace.offers_stashes() {
            commands.push(command(
                git_text(cx).stash_changes_ellipsis,
                t.menu_thread,
                Box::new(StashChanges),
            ));
        }
    }
    if thread || draft {
        commands.extend([
            command(t.choose_model, t.menu_thread, Box::new(ToggleModelPicker)),
            command(
                t.choose_permissions,
                t.menu_thread,
                Box::new(ToggleModePicker),
            ),
        ]);
    }
    if draft {
        commands.extend([
            command(
                git_text(cx).choose_workspace,
                t.menu_thread,
                Box::new(ToggleWorkspacePicker),
            ),
            command(
                git_text(cx).choose_branch,
                t.menu_thread,
                Box::new(ToggleBranchPicker),
            ),
            command(
                git_text(cx).use_previous_worktree,
                t.menu_thread,
                Box::new(UsePreviousWorktree),
            ),
        ]);
    }
    commands.push(command(
        git_text(cx).checkout_pull_request,
        t.menu_thread,
        Box::new(OpenPullRequestInNewThread),
    ));
    if thread {
        commands.push(command(
            git_text(cx).copy_pull_request_number,
            t.menu_thread,
            Box::new(CopyPullRequestNumber),
        ));
    }
    if let Some(on) = suggestions {
        commands.push(PaletteCommand {
            checked: on,
            ..command(
                tern_composer_view::text::t(cx).suggest_next_prompt,
                t.menu_thread,
                Box::new(ToggleSuggestions),
            )
        });
    }
    let scheduled = tern_scheduled_view::text::t(cx);
    commands.extend([
        command(
            scheduled.palette_new,
            scheduled.section,
            Box::new(NewScheduledTask),
        ),
        command(
            scheduled.palette_open,
            scheduled.section,
            Box::new(OpenScheduledTasks),
        ),
    ]);
    commands.push(command(t.menu_settings, "tern", Box::new(OpenSettings)));
    commands.push(command(t.menu_quit, "tern", Box::new(Quit)));
    commands.retain(|command| !workspace.rests(command.action.as_ref()));
    commands
}

impl Host for Workspace {
    fn palette_commands(&self, cx: &App) -> Vec<PaletteCommand> {
        commands(self, cx)
    }

    fn palette_shell(&self) -> &Shell {
        self.shell()
    }

    fn palette_threads(&self, cx: &App) -> Vec<&ThreadShell> {
        let shell = self.shell();
        let prefs = prefs::get(cx);
        let everything = shell.sidebar(&tern_sidebar::View {
            origin: self.servers().active_key().map_or("", ServerKey::origin),
            settings: &prefs.sidebar,
            query: "",
            shelves: Shelves {
                snoozed: true,
                settled: true,
            },
            collapsed: &Default::default(),
            now: Timestamp::now(),
        });
        everything
            .threads()
            .filter_map(|id| shell.threads.iter().find(|thread| &thread.id == id))
            .collect()
    }

    /// All but the No project, which a command of its own opens one in.
    fn palette_projects(&self) -> Vec<&tern_protocol::shell::ProjectShell> {
        let projects = self.shell().projects.iter();
        projects
            .filter(|project| !self.is_no_project_here(project))
            .collect()
    }

    fn palette_branch<'a>(&'a self, thread: &'a ThreadShell) -> Option<&'a str> {
        self.state.checkout(thread).matching_branch(thread)
    }

    fn jump_threads(&self, _: &App) -> Vec<ThreadId> {
        self.state
            .sidebar_listing(Timestamp::now())
            .threads()
            .take(9)
            .cloned()
            .collect()
    }

    fn palette_selected(&self) -> Option<&ThreadId> {
        self.state.selected()
    }

    fn palette_focus(&self) -> &FocusHandle {
        &self.stage.chrome.focus_handle
    }

    fn palette_backend(&self) -> Option<&Backend> {
        self.backend()
    }

    /// Opens a thread chosen in the palette, telling the server the query
    /// that picked it, so the thread ranks first for it next time.
    fn open_picked_thread(&mut self, thread: ThreadId, query: &str, cx: &mut Context<Self>) {
        self.change_pages(PageChange::Close(Layer::Settings), cx);
        let picked = tern_search::palette::picked_query(query);
        let query = (!picked.is_empty()).then_some(picked);
        self.take(Input::SelectFound { thread, query }, cx);
    }

    fn open_picked_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.change_pages(PageChange::Close(Layer::Settings), cx);
        self.new_thread(project, cx);
    }

    /// Opens the command palette, unless there is no server to work on.
    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.servers().is_empty() {
            return;
        }
        self.refresh_worktree_branches(Reread::Stale, cx);
        pickers::open_palette(cx.weak_entity(), window, cx);
    }

    /// Opens the file picker on the folder the thread on screen works in, or
    /// the project of the new thread.
    fn open_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        let project = self.screen_project();
        let cwd = self.composer_folder();
        let target = cwd.map(|cwd| PickerTarget {
            name: project.map_or_else(|| cwd.clone(), |project| project.title.clone()),
            cwd,
        });
        let local = self.on_this_mac();
        let workspace = cx.weak_entity();
        let picker = pickers::open_file_picker(workspace, backend, target, local, window, cx);
        self.file_picker = picker.downgrade();
    }
}

impl Workspace {
    /// The project of the thread or new thread on screen.
    pub(super) fn screen_project(&self) -> Option<&tern_protocol::shell::ProjectShell> {
        let id = self
            .selected_thread()
            .map(|thread| &thread.project_id)
            .or(self.state.draft())?;
        self.shell()
            .projects
            .iter()
            .find(|project| &project.id == id)
    }

    /// The folder the thread on screen works in, or the project's folder of
    /// the new thread, where the composer finds files to mention.
    pub(super) fn composer_folder(&self) -> Option<String> {
        self.thread_folder()
            .or_else(|| self.state.draft_root().map(str::to_owned))
    }
}
