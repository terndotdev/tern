//! The main window: the thread list beside the selected thread.

use gpui_kit::base::actions::{Cancel, Confirm};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_composer::new_thread;
use tern_composer::relocate;
use tern_connections::node::NoNode;
use tern_connections::servers::{self, ServerKey, ServerProject, ServerRun, ServerThread, Servers};
use tern_connections::{folders, local_server, project, saved};
use tern_connections_view::connect::{ConnectForm, add_server, render_connect};
use tern_connections_view::local::add_local_on_launch;
use tern_connections_view::presence::Watcher;
use tern_connections_view::text::t as servers_text;
use tern_conversation::file_links::LinkItem;
use tern_conversation::file_links::{self, OpenWith};
use tern_conversation::file_open::{self, MediaKind};
use tern_conversation_view::text::t as conversation_text;
use tern_core::command::{Attempt, Refused};
use tern_core::outgoing::Outgoing;
use tern_core::shell::Shelves;
use tern_core::{Endpoint, Shell, command, is_settled};
use tern_git::changes::Scope;
use tern_listings_view::link_menu::LinkMenu;
use tern_notifications::Notifier;
use tern_notifications::present::DismissToasts;
use tern_notifications_view::{notify, toast};
use tern_panel_view::docks::{self as panel_docks, DockResize, Docks};
use tern_panel_view::placement::PanelMode;
use tern_protocol::command::Command;
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId};
use tern_protocol::project::{ProjectMutation, SearchEntriesResult};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::server::{ServerConfig, ServerSettings, SettingsPatch};
use tern_protocol::shell::ModelSelection;
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread_links::{self, ThreadLink};
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_providers::usage_limits;
use tern_providers_interface::modes;
use tern_scheduled_view::host::{ScheduledState, ScheduledTasksShown};
use tern_scheduled_view::step_bar;
use tern_scheduled_view::workflows::text::t as workflows_text;
use tern_sidebar::command as sidebar_command;
use tern_sidebar::selection::Selection;
use tern_sidebar::title::{self, Outcome};
use tern_sidebar::undo::{self, Undos};
use tern_sidebar::visits::{Visit, VisitTracker};
use tern_sidebar::{ShellSidebar as _, pin_order, search};
use tern_sidebar_view::edge::SidebarResize;
use tern_sidebar_view::list::SidebarList;
use tern_sidebar_view::tabs::Tab;

use crate::l10n::{self, t};
use crate::prefs;
use crate::settings_page::{SettingsEvent, SettingsPage};
use crate::state::{Input, State};
use crate::thread_view::{
    CommandCatalog, ComposerParts, GUTTER, SideChatDraft, ThreadView, ThreadViewEvent,
    column_width, in_lane,
};
use crate::{
    AddServer, CopyPullRequestNumber, FindInThread, FindThread, FloatScreen, NewThread,
    NewThreadWithoutProject, NextThread, OpenIssues, OpenPullRequestInNewThread, OpenPullRequests,
    OpenUsage, OpenWorkflows, PreviousThread, RegenerateTitle, RenameThread, StashChanges,
    SteerQueued, ToggleBranchPicker, ToggleChanges, ToggleDevices, ToggleDocker, ToggleModePicker,
    ToggleModelPicker, TogglePin, ToggleProjectSearch, TogglePullRequest, ToggleSettle,
    ToggleSidebar, ToggleSourceControl, ToggleSuggestions, ToggleThreadPanel,
    ToggleWorkspacePicker, UndoThreadAction, UsePreviousWorktree,
};
use tern_backend::{Backend, ConnectionStatus, Event};
use tern_conversation_view::file_panel::{self, FilePanel};
use tern_devices_view::device_panel::{DeviceInput, DevicePanel};
use tern_devices_view::mini_player::Host as _;
use tern_git_view::changes_panel::{ChangesEvent, ChangesPanel};
use tern_git_view::text::t as git_text;
use tern_search_view::palette::{FilePicker, Host as _};
use tern_search_view::search_panel::SearchPanel;
use tern_search_view::{ToggleCommandPalette, ToggleFilePicker};
use tern_sidebar_interface::{
    JumpToThread1, JumpToThread2, JumpToThread3, JumpToThread4, JumpToThread5, JumpToThread6,
    JumpToThread7, JumpToThread8, JumpToThread9,
};
use tern_sidebar_view::text::t as sidebar_text;
use tern_terminal_view::{
    CloseTerminal, NewTerminal, NextTerminal, PreviousTerminal, ToggleTerminal,
};
use tern_thread_panel_view::hover::{self, Hover};
use tern_ui::look::{self, Lucide};
use tern_ui::text;

mod accounts;
mod alerts;
mod app_menu;
mod archive_page;
mod claude_install;
mod claude_sdk;
mod composition;
mod connect;
mod crash_reports;
mod devices;
mod dialogs;
mod docker;
mod docks;
mod events;
mod failures;
mod file_saves;
mod files;
mod find;
mod git;
mod git_actions;
mod git_status;
mod launcher;
mod limits;
mod listings;
#[cfg(target_os = "macos")]
mod mac_app;
mod mcp_sign_in;
mod menus;
mod mini_player;
mod model_options;
mod model_picker;
mod new_subagent;
mod no_project;
mod node_lock;
mod open_files;
mod open_in_editor;
mod own_panel;
mod palette;
mod panel_agents;
mod performance;
mod preview_agents;
mod previews;
mod project_search;
mod providers;
mod pull_requests;
mod right_panel;
mod scheduled;
mod settings;
mod side_chat;
mod sidebar;
mod stash;
mod subagent_tabs;
mod terminals;
#[cfg(test)]
mod test_support;
mod text_selection;
mod thread_panel;
mod threads;
mod title_bar;
mod unsaved;
mod usage;
mod workflows;

use dialogs::*;
use menus::FileAction;
use tern_git::status_reads::Reread;
use text_selection::{TextPane, TextPanes, without_text};

/// The workspace's key context, for shortcuts a focused field should win.
pub const CONTEXT: &str = "Workspace";
pub use file_saves::{
    auto_save_changed, close_when_saved, finish_file_saves, quit_when_saved, restart_when_saved,
    update_when_saved,
};
pub use listings::install_listings;
pub use mcp_sign_in::McpSignIns;
pub(crate) use mcp_sign_in::{mcp_sign_in_request, sign_in_from_settings};
pub(crate) use node_lock::{NodeLock, is_locked};
pub use providers::install_providers;
pub use scheduled::{install_scheduled, open_thread, thread_title};
pub(crate) use sidebar::RENAME_CONTEXT;
pub use tern_connections_view::front::finish_fronts;
pub use usage::install_usage;
pub(crate) use workflows::are_on as workflows_are_on;

/// A server tern follows, and what it sent.
struct Server {
    /// The session token, to tell a refused one from the one saved.
    token: String,
    backend: Backend,
    status: ConnectionStatus,
    shell: Shell,
    /// Decides when the server's threads notify.
    notifier: Notifier,
    /// Has it look again when a completion it held back is due.
    notifier_timer: Option<Task<()>>,
    /// The server's Claude runs a usage limit stopped.
    limited_runs: tern_providers::claude_accounts::LimitedRuns,
    /// What the server can run, once it said.
    config: Option<ServerConfig>,
    /// The open usage confirmation, invalidated when its instance changes.
    usage_prompt: Option<std::rc::Weak<limits::AccessAsk>>,
    /// Advances on every settings snapshot, including identical replacements.
    settings_revision: std::rc::Rc<std::cell::Cell<u64>>,
    /// Provider readings before the thread summary clears expired windows.
    usage_reports: tern_providers::usage_comparison::Reports,
    /// The server's devices and which thread has which open.
    device_state: DeviceServiceState,
    /// Whether the server sent its devices yet.
    device_state_loaded: bool,
    /// The terminals of the server's threads.
    terminals: terminals::ServerTerminals,
    /// The server's scheduled tasks.
    scheduled: ScheduledState,
    /// The server's workflow runs, and the one that is open.
    workflows: tern_scheduled::workflows::state::Workflows,
    /// Decides when the server's workflow runs notify.
    workflow_notifier: tern_notifications::workflows::WorkflowNotifier,
    /// The threads the server's agents started, and the coordinator of theirs
    /// that is open.
    coordination: tern_scheduled::coordination::Coordination,
    /// Decides when the workers among them notify that the thread lists leave
    /// out.
    worker_notifier: tern_notifications::coordination::WorkerNotifier,
    /// Its provider instances' sign-in and install, by instance id.
    provider_setup: std::collections::HashMap<String, tern_providers_view::host::SetupState>,
    /// The instances whose setup the backend follows.
    setup_watched: Vec<String>,
    /// The provider instances a card's refresh is checking, until the
    /// server answers.
    card_refreshing: std::collections::HashSet<String>,
    /// Refreshes of the server's usage limits.
    limits_refresh: usage_limits::LimitsRefresh,
    limits_timer: Option<Task<()>>,
    /// When a window of its limits next resets, and the timer that reads
    /// them again then.
    reset_at: Option<Timestamp>,
    _reset_timer: Option<Task<()>>,
    _follow: Task<()>,
}

/// What a server that sent nothing yet holds.
static NOTHING_YET: std::sync::LazyLock<(Shell, DeviceServiceState)> =
    std::sync::LazyLock::new(Default::default);

pub struct Workspace {
    /// What the window knows, which takes over the fields below step by step
    /// (docs/state.md).
    state: State,
    /// Every server tern follows. The active one is the one the window works
    /// on: the thread on screen, the pickers and the shortcuts are its.
    servers: Servers<Server>,
    /// A thread of the active server.
    selected: Option<ThreadId>,
    /// A child opened from Lineage can be omitted from the shell.
    opened_subagent_title: Option<SharedString>,
    /// The active server's threads picked with Command-click and
    /// Shift-click, for one action on all of them.
    picked: Selection,
    /// With no thread selected, the project a new thread would start in.
    draft: Option<ProjectId>,
    /// A thread the server started for us that the shell has not listed yet.
    /// It opens once it is listed.
    launched: Option<ThreadId>,
    /// The new thread waiting for the server's No project.
    no_project: Option<no_project::Opening>,
    /// The models the server can start a thread with.
    models: Vec<ModelChoice>,
    /// What the user chose for the new thread.
    draft_overrides: new_thread::Overrides,
    /// The options the user last chose for each model, as the preferences
    /// keep them, for reading the new thread's model where there is no
    /// `App`.
    model_options: tern_providers::model_options::RememberedOptions,
    /// The new thread's workspace and branch, and the branches to pick from.
    git: git::DraftGit,
    /// The Git state of the thread on screen and the action running on it.
    thread_git: git_actions::ThreadGit,
    /// The stashes of the thread's folder.
    stashes: stash::ThreadStashes,
    /// The archive page while it shows in place of the conversation.
    archive: Option<Entity<tern_sidebar_view::archive::ArchivePage>>,
    /// Where focus was before the archive opened, to go back to.
    focus_before_archive: Option<FocusHandle>,
    /// The Pull Requests or Issues page while it shows in place of the
    /// conversation.
    listing: Option<listings::Listing>,
    listing_panel_open: bool,
    listing_link_menu: Option<LinkMenu>,
    /// Where focus was before the page opened, to go back to.
    focus_before_listing: Option<FocusHandle>,
    /// The Workflows page while it shows in place of the conversation.
    workflows: Option<Entity<tern_scheduled_view::workflows::WorkflowsPage>>,
    /// Where focus was before the page opened, to go back to.
    focus_before_workflows: Option<FocusHandle>,
    /// The Usage page while it shows over the window.
    usage: Option<Entity<tern_usage_view::page::UsagePage>>,
    /// Where focus was before the Usage page opened, to go back to.
    focus_before_usage: Option<FocusHandle>,
    /// The reset credit redeemed from the Usage page last, and what the
    /// server answered, while the page shows.
    usage_reset: Option<tern_usage::limits::ResetStatus>,
    /// Tells the server the user sees the selected thread.
    visits: VisitTracker,
    /// A visit held back by the throttle.
    _pending_visit: Option<Task<()>>,
    /// Holds focus when no field does, so shortcuts still reach the workspace.
    focus_handle: FocusHandle,
    /// Holds focus after a press on the sidebar, so Cmd-F searches the
    /// threads and the rename key renames the selected one.
    sidebar_focus: FocusHandle,
    /// A press of the shortcut that renames the selected thread, waiting for
    /// the key event that says whether the key repeats.
    rename_press: tern_core::panel::close_key::Press,
    /// Holds focus after a press on a file the panel shows, so Cmd-F finds
    /// in it.
    file_focus: FocusHandle,
    /// Holds focus in the panel when nothing in its tab does, so the
    /// panel's shortcuts, such as closing its tab, still reach it.
    panel_focus: FocusHandle,
    /// A press of the shortcut that closes the panel's tab, waiting for
    /// the key event that says whether the key repeats.
    close_tab_press: tern_core::panel::close_key::Press,
    /// Filters the thread list by title.
    search: Entity<InputState>,
    _search_changes: Subscription,
    /// What last failed, and why.
    error: Option<Failure>,
    /// News of a change that went through, such as a title kept.
    notice: Option<SharedString>,
    /// An account's email in [`Self::notice`], which shows masked until the
    /// cursor is over it.
    notice_email: Option<SharedString>,
    /// A file that could not open, with the timer that puts the notice away.
    file_notice: Option<(tern_conversation_view::notice::FileNotice, Task<()>)>,
    /// The files messages carry being fetched to open, by attachment id,
    /// with their names and whose panel asked.
    opening_attachments:
        std::collections::HashMap<String, (String, tern_core::panel::owners::Owner)>,
    /// The title generations asked for and not yet ended.
    regenerating: Vec<title::Request>,
    /// The thread actions that can still be undone.
    undos: Undos,
    /// Ends the undo notice a while after the latest action.
    _undo_expiry: Option<Task<()>>,
    /// The composer's model picker.
    model_picker: Entity<tern_providers_view::model_picker::ModelPicker>,
    /// The model picker of the conversation beside the thread.
    side_model_picker: Entity<tern_providers_view::model_picker::ModelPicker>,
    /// The model picker of the step picked on the Workflows page.
    step_agent_picker: Entity<tern_providers_view::model_picker::ModelPicker>,
    /// What the controls of the conversation beside the thread change: the
    /// subagent it shows, or the new one it starts.
    beside_target: Option<Target>,
    /// The model and modes picked for the new subagent each thread's panel
    /// starts, by the thread.
    subagent_overrides: std::collections::HashMap<ThreadId, new_thread::Overrides>,
    /// The subagents the user started that the shell does not list yet.
    starting_subagents: Vec<new_subagent::Starting>,
    /// The composer's permissions picker, which a shortcut opens.
    mode_picker_focus: FocusHandle,
    /// The picker open now, if any.
    open_picker: Option<Picker>,
    /// Where focus was before a shortcut opened a picker, to go back to
    /// once it closes.
    focus_before_picker: Option<FocusHandle>,
    thread_view: Entity<ThreadView>,
    /// Whether the sidebar is put away, for more room.
    sidebar_hidden: bool,
    /// Whether the active server is checking its providers again, from the
    /// composer's provider notice.
    providers_refreshing: bool,
    /// Whether the thread panel is open, pinned beside the conversation or
    /// as a popover under the top bar's button.
    thread_panel_open: bool,
    thread_panel_hover: Hover,
    thread_resources: thread_panel::Resources,
    host_pressure: performance::HostPressure,
    subagents_fold: tern_thread_panel::agents::SubagentsFold,
    /// Where the conversation and the pinned card beside it were last laid
    /// out, in window coordinates, to tell whether the card fits.
    thread_panel_area: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// The settings, while they show in place of the sidebar and the thread.
    settings: Option<(Entity<SettingsPage>, Subscription)>,
    /// Where focus was before the settings opened, to go back to.
    focus_before_settings: Option<FocusHandle>,
    /// Which shelves below the projects the user opened.
    shelves: Shelves,
    /// Whether the sidebar lists the threads or the workflow runs.
    sidebar_tabs: sidebar::runs::Tabs,
    /// The sidebar's list and the rows it shows.
    sidebar: SidebarList<ServerKey>,
    /// Counts the servers' news that can change the sidebar's rows.
    sidebar_epoch: u64,
    /// The sidebar's width while its edge is dragged, until the drag ends.
    dragged_sidebar_width: Option<f32>,
    /// The panel beside the conversation, of what is on screen.
    panel: own_panel::ThreadPanel,
    /// The panels of the active server's other threads.
    panels: tern_core::panel::owners::Panels<own_panel::ThreadPanel>,
    /// How the panel was at the last quit, if it was open, until the first
    /// thread shows.
    panel_on_launch: Option<PanelMode>,
    /// The files asked of the server for a panel.
    panel_reads: Vec<own_panel::PanelRead>,
    /// Set as another panel comes on screen, so focus the old one held goes
    /// to the workspace.
    panel_changed: bool,
    /// What the panel shows with no tab open, to pick what to open.
    panel_launcher: Entity<launcher::Launcher>,
    /// The menu of the "+" after the panel's tabs, and whether it is open.
    add_menu: Entity<launcher::Launcher>,
    add_menu_open: bool,
    app_menu: Option<app_menu::Open>,
    _launcher_events: [Subscription; 2],
    /// The edits of files on their way to the server, by file.
    file_saves: tern_conversation::file_saves::FileSaves<file_saves::Writer>,
    /// Restore the prior drawer only when its first existing terminal is available.
    restore_drawer_on_launch: bool,
    /// Set when the terminal on screen ended, so the next frame gives focus
    /// to the tab beside it or the conversation.
    refocus_after_terminal: Option<terminals::Refocus>,
    /// The Docker engine's containers, while their tab is open.
    docker: Option<Entity<tern_docker_view::docker_panel::DockerPanel>>,
    /// The number the last browser tab took.
    next_preview: u64,
    previews_reported: preview_agents::Reported,
    /// The window this is in.
    window: AnyWindowHandle,
    /// The text search the server runs now, and the number the last one took.
    content_search: Option<project_search::Sent>,
    content_searches: u64,
    /// The number the last Files tab took.
    next_files: u64,
    /// Whether the edge of the Files tab's tree is being dragged.
    files_pane_dragged: bool,
    /// The last layout and the size previewed during a splitter drag.
    docks: Docks,
    /// Which pane the window's selected text is in.
    text_panes: std::rc::Rc<TextPanes>,
    /// The provider instances that cannot rewind a conversation.
    no_rewind: std::collections::HashSet<String>,
    /// The device the selected thread has open, in the panel.
    device: Option<(String, Entity<DevicePanel>, [Subscription; 6])>,
    /// The setup of the server's devices, while it is open.
    device_setup: WeakEntity<tern_devices_view::device_setup::DeviceSetup>,
    /// The devices the user opened, by thread, the latest last. Closing one
    /// closes it on the server.
    user_devices: tern_devices::user_devices::UserDevices,
    /// The screens the threads float over the conversation.
    floating: mini_player::Floating,
    /// The mirror of another Mac app's window, while its tab is open.
    #[cfg(target_os = "macos")]
    mac_app: Option<Entity<tern_devices_view::mac_app_panel::MacAppPanel>>,
    /// The thread whose work a new thread is starting to carry on, and the
    /// new one's first message.
    moving_from: Option<(ThreadId, MessageId)>,
    /// What the server found in messages, and the query it ran.
    message_search: Option<(String, Vec<ThreadSearchMatch>)>,
    /// Waits for typing to pause before searching messages.
    _search_wait: Option<Task<()>>,
    /// The open folder browser, which the server's listings go to.
    /// The open file picker, which the server's searches go to.
    file_picker: WeakEntity<FilePicker<Workspace>>,
    /// The palette query that picked the thread being opened, for the visit
    /// that tells the server it opened.
    visit_query: Option<String>,
    /// Redraws now and then, so a snooze that ends puts its thread back.
    _clock: Task<()>,
    /// Looks for a sign-in or sign-out with the Claude Code CLI.
    _claude_sign_in: Task<()>,
    _google_sign_in: Task<()>,
    /// The Claude accounts tern keeps.
    claude: accounts::ClaudeAccounts,
    /// Claude Code being installed from its card.
    claude_install: Option<claude_install::Installing>,
    /// Messages to Claude Code waiting for its server's Claude Agent SDK.
    claude_sdk_waits: tern_providers::claude_sdk::Waits<ServerKey, claude_sdk::Wait>,
    /// The dialog asking to install the SDK, while it is open.
    claude_sdk_asking: std::rc::Weak<()>,
    /// The connect form, shown while no server is connected.
    connect_form: ConnectForm,
    /// Why tern is held to its start screen, while it is.
    node_lock: Option<NoNode>,
    _thread_view_events: Subscription,
    /// The conversation of the side chat open beside the thread, in the
    /// panel.
    side_view: Entity<ThreadView>,
    _side_view_events: Subscription,
    /// The side chat open beside each thread, and the one on its way, with
    /// the message to send it first.
    side_chats: tern_conversation::side_chat::SideChats<SideChatDraft>,
    /// Gives up on a side chat the shell does not list in time.
    _side_chat_wait: Option<Task<()>>,
    /// The agent that waits for the side chat on its way, if one asked for it.
    side_chat_asked: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    /// Keeps the Changes tab on the thread's turns as they end.
    _thread_view_changes: Subscription,
    /// Draws the conversation again whenever the workspace changes, since
    /// the conversation is cached and draws the workspace's composer
    /// controls.
    _thread_view_follows: Subscription,
    /// Desktop delivery can finish after the shell update drew the sidebar.
    _unseen_changes: Subscription,
    _language_changes: Subscription,
    /// Whether the window is the one the user works in, where they see
    /// for themselves what notifications would say.
    window_active: bool,
    _window_activation: Subscription,
    _focus_lost: Subscription,
    /// How the window is, which each backend reports to its server.
    presence: Watcher,
}

impl Workspace {
    pub fn new(saved: saved::Saved, window: &mut Window, cx: &mut Context<Self>) -> Self {
        tern_notifications_view::notify::attach_main_window(window);
        let locale = text::locale(cx);
        let connect_form = ConnectForm::new(locale, window, cx);
        let thread_view = cx.new(|cx| ThreadView::new(window, cx));
        // The composer shows the mode and model controls, which the
        // workspace keeps.
        #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
        let workspace = cx.weak_entity();
        let catalog_workspace = workspace.clone();
        thread_view.update(cx, |view, _| {
            view.set_composer_controls(std::rc::Rc::new(move |cx: &mut App| {
                workspace
                    .update(cx, |this, cx| ComposerParts {
                        mode: this.render_mode_control(Pane::Main, cx),
                        model: this.render_model_control(Pane::Main, cx),
                        notice: this.render_provider_notice(Pane::Main, cx),
                    })
                    .unwrap_or_default()
            }));
            view.set_command_catalog(std::rc::Rc::new(move |cx: &mut App| {
                catalog_workspace
                    .upgrade()
                    .map(|workspace| workspace.read(cx).command_catalog(Pane::Main))
                    .unwrap_or_default()
            }));
        });
        let git = git::DraftGit::new(window, cx);
        let model_picker = model_picker::new(Pane::Main, window, cx);
        let side_model_picker = model_picker::new(Pane::Beside, window, cx);
        let step_agent_picker = workflows::agent_picker::new(window, cx);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let saved_panels = prefs::get(cx).panels;
        let mut panel = own_panel::ThreadPanel::default();
        let panel_on_launch =
            Some(saved_panels.tools.mode).filter(|mode| *mode != PanelMode::Collapsed);
        if panel_on_launch.is_some() {
            panel.tabs.toggle_collapsed();
        }
        let panel_launcher =
            cx.new(|cx| launcher::Launcher::new(launcher::Style::Empty, launcher::label, cx));
        let add_menu =
            cx.new(|cx| launcher::Launcher::new(launcher::Style::Menu, launcher::label, cx));
        let launcher_events = [&panel_launcher, &add_menu].map(|launcher| {
            cx.subscribe_in(
                launcher,
                window,
                |this, _, open: &launcher::Open, window, cx| this.open_surface(open.0, window, cx),
            )
        });
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(sidebar_text(cx).search_placeholder));
        let language_changes = cx.observe_global_in::<prefs::Prefs>(window, |this, window, cx| {
            this.model_options = prefs::get(cx).model_options;
            this.relocalize(window, cx);
            tern_connections_view::front::front_settings_changed(cx);
            // Such as the thread panel pinned or unpinned.
            cx.notify();
        });
        let search_changes = cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.search_messages(cx);
                cx.notify();
            }
        });
        let thread_view_events = cx.subscribe_in(&thread_view, window, Self::thread_view_event);
        // The side chat pane's conversation, in the panel beside the thread.
        let side_view = cx.new(|cx| {
            let mut view = ThreadView::new(window, cx);
            view.set_side_pane();
            view
        });
        #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
        let (side_catalog_workspace, side_controls_workspace) =
            (cx.weak_entity(), cx.weak_entity());
        side_view.update(cx, |view, _| {
            // A subagent's composer has the mode and model controls of its
            // own thread. A side chat's keeps what it forked with.
            view.set_composer_controls(std::rc::Rc::new(move |cx: &mut App| {
                side_controls_workspace
                    .update(cx, |this, cx| ComposerParts {
                        mode: this.render_mode_control(Pane::Beside, cx),
                        model: this.render_model_control(Pane::Beside, cx),
                        notice: this.render_provider_notice(Pane::Beside, cx),
                    })
                    .unwrap_or_default()
            }));
            view.set_command_catalog(std::rc::Rc::new(move |cx: &mut App| {
                side_catalog_workspace
                    .upgrade()
                    .map(|workspace| workspace.read(cx).command_catalog(Pane::Beside))
                    .unwrap_or_default()
            }));
        });
        let side_view_events = cx.subscribe_in(&side_view, window, Self::thread_view_event);
        let thread_view_changes = cx.observe(&thread_view, |this, _, cx| {
            this.sync_changes(cx);
            this.sync_files_changes(cx);
        });
        // The conversation is drawn from its cache unless it changed, so a
        // device's frames, a terminal's output or any other view drawing
        // again does not lay its rows out again. It draws the workspace's
        // composer controls, so it draws again whenever the workspace does.
        let unseen_changes = cx.observe_global::<notify::Unseen>(|_, cx| cx.notify());
        let mut previous_route = Vec::new();
        let thread_view_follows = cx.observe_self(move |this, cx| {
            this.thread_view.update(cx, |_, cx| cx.notify());
            let route = this.shown_alerts();
            if route != previous_route {
                if this.window_active {
                    this.track_visit(cx);
                    alerts::dismiss(&route, cx);
                }
                previous_route = route;
            }
        });
        let window_activation = cx.observe_window_activation(window, |this, window, cx| {
            let was_active = this.window_active;
            this.window_active = window.is_window_active();
            if !this.window_active {
                this.close_app_menu(window, cx);
                // A drag whose release went to another window ends here.
                this.end_player_drag(cx);
                tern_ui::hover_card::dismiss_window(window, cx);
                hover::schedule_dismissal(this, window, cx);
            }
            if this.window_active {
                // X11 may say again that the window at the front has the
                // keyboard, while the user is composing.
                if !was_active {
                    composition::keep_left_behind(window, cx);
                    // The user may have installed Node meanwhile.
                    tern_connections_view::front::look_again(this, cx);
                }
                // Coming back reveals only the destination on screen.
                notify::refresh_permission(cx);
                this.track_visit(cx);
                alerts::dismiss(&this.shown_alerts(), cx);
                // Work outside tern, such as a commit in a terminal, shows on return.
                this.refresh_git();
                if prefs::get(cx).sidebar.shows_branches() {
                    this.read_sidebar_branches(Reread::Always);
                } else if this.listing.is_some() {
                    this.refresh_worktree_branches(None, Reread::Always);
                }
                cx.notify();
            }
        });
        // Focus in a panel that went with its thread would leave the
        // shortcuts nowhere to go.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            if std::mem::take(&mut this.panel_changed) {
                window.focus(&this.focus_handle, cx);
            }
        });
        let mut this = Self {
            state: State::new(locale),
            connect_form,
            node_lock: None,
            servers: Servers::default(),
            selected: None,
            opened_subagent_title: None,
            picked: Selection::default(),
            draft: None,
            launched: None,
            no_project: None,
            error: None,
            notice: None,
            notice_email: None,
            file_notice: None,
            opening_attachments: std::collections::HashMap::new(),
            regenerating: Vec::new(),
            undos: Undos::default(),
            _undo_expiry: None,
            model_picker,
            side_model_picker,
            step_agent_picker,
            beside_target: None,
            subagent_overrides: std::collections::HashMap::new(),
            starting_subagents: Vec::new(),
            mode_picker_focus: cx.focus_handle(),
            open_picker: None,
            focus_before_picker: None,
            focus_handle,
            sidebar_focus: cx.focus_handle(),
            rename_press: Default::default(),
            file_focus: cx.focus_handle(),
            panel_focus: cx.focus_handle(),
            close_tab_press: Default::default(),
            search,
            _search_changes: search_changes,
            visits: VisitTracker::default(),
            _pending_visit: None,
            archive: None,
            focus_before_archive: None,
            listing: None,
            listing_panel_open: false,
            listing_link_menu: None,
            focus_before_listing: None,
            workflows: None,
            focus_before_workflows: None,
            usage: None,
            focus_before_usage: None,
            usage_reset: None,
            models: Vec::new(),
            draft_overrides: new_thread::Overrides::default(),
            model_options: prefs::get(cx).model_options,
            git,
            thread_git: git_actions::ThreadGit::default(),
            stashes: stash::ThreadStashes::default(),
            thread_view,
            sidebar_hidden: false,
            providers_refreshing: false,
            thread_panel_open: prefs::get(cx).thread_panel_pinned,
            thread_panel_hover: Hover::new(cx),
            thread_resources: Default::default(),
            host_pressure: Default::default(),
            subagents_fold: Default::default(),
            thread_panel_area: std::rc::Rc::default(),
            settings: None,
            focus_before_settings: None,
            shelves: Shelves::default(),
            sidebar_tabs: Default::default(),
            sidebar: SidebarList::default(),
            sidebar_epoch: 0,
            dragged_sidebar_width: None,
            message_search: None,
            panel,
            panels: Default::default(),
            panel_on_launch,
            panel_reads: Vec::new(),
            panel_changed: false,
            panel_launcher,
            add_menu,
            add_menu_open: false,
            app_menu: None,
            _launcher_events: launcher_events,
            file_saves: Default::default(),
            restore_drawer_on_launch: saved_panels.terminal.mode != PanelMode::Collapsed,
            refocus_after_terminal: None,
            #[cfg(target_os = "macos")]
            mac_app: None,
            docker: None,
            next_preview: 0,
            previews_reported: Default::default(),
            window: window.window_handle(),
            content_search: None,
            content_searches: 0,
            next_files: 0,
            files_pane_dragged: false,
            docks: Docks::default(),
            text_panes: Default::default(),
            no_rewind: Default::default(),
            device: None,
            device_setup: WeakEntity::new_invalid(),
            user_devices: Default::default(),
            floating: Default::default(),
            moving_from: None,
            _search_wait: None,
            file_picker: WeakEntity::new_invalid(),
            visit_query: None,
            _claude_sign_in: limits::watch_claude_sign_in(cx),
            _google_sign_in: limits::watch_google_sign_in(cx),
            claude: Default::default(),
            claude_install: None,
            _clock: cx.spawn(async move |this, cx| {
                let mut ticks = 0u32;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    ticks = ticks.wrapping_add(1);
                    // Each second while a thread works, for its time on the
                    // sidebar; else each half minute, for the times ago.
                    let ticked = this.update(cx, |this, cx| {
                        let working = this.servers.iter().any(|(_, server)| {
                            server
                                .shell
                                .threads
                                .iter()
                                .any(|thread| thread.status.is_live())
                        });
                        // Each second too while the thread panel counts
                        // the seconds since the providers' limits were
                        // checked.
                        let checking = this.thread_panel_shows() && this.limits_checked_lately();
                        if working
                            || checking
                            || this.thread_panel_agent_clock(cx)
                            || ticks.is_multiple_of(30)
                        {
                            cx.notify();
                        }
                        if ticks.is_multiple_of(30) {
                            this.draw_workflows(cx);
                        }
                    });
                    if ticked.is_err() {
                        break;
                    }
                }
            }),
            _thread_view_events: thread_view_events,
            claude_sdk_waits: Default::default(),
            claude_sdk_asking: std::rc::Weak::new(),
            side_view,
            _side_view_events: side_view_events,
            side_chats: Default::default(),
            _side_chat_wait: None,
            side_chat_asked: None,
            _thread_view_changes: thread_view_changes,
            _thread_view_follows: thread_view_follows,
            _unseen_changes: unseen_changes,
            _language_changes: language_changes,
            window_active: window.is_window_active(),
            _window_activation: window_activation,
            _focus_lost: focus_lost,
            presence: Watcher::new(window, cx, |this: &Self| &this.presence),
        };
        for endpoint in saved.endpoints {
            this.follow(endpoint, cx);
        }
        // A later server may have started after the first one failed.
        if !this.servers.is_empty()
            && let Some(error) = this.connect_form.error.take()
        {
            this.notice = Some(error);
        }
        let active = saved
            .active
            .map(ServerKey)
            .filter(|key| this.servers.contains(key))
            .or_else(|| this.servers.keys().next().cloned());
        if let Some(active) = active {
            this.switch_to(&active, cx);
        }
        if let Some(error) = saved.error {
            let error =
                (tern_connections_view::text::text(locale).session_unreadable)(&error.0).into();
            this.connection_error(error);
        }
        add_local_on_launch(&mut this, cx);
        this.load_claude_accounts(cx);
        this
    }

    /// The shell of the active server.
    fn shell(&self) -> &Shell {
        active_shell(&self.servers)
    }

    /// The active server's providers, or none before its config arrives.
    fn providers(&self) -> &[tern_protocol::server::ServerProvider] {
        self.server_config()
            .map_or(&[], |config| config.providers.as_slice())
    }

    fn server_config(&self) -> Option<&ServerConfig> {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
    }

    /// The backend of the active server, or `None` when there is none.
    fn backend(&self) -> Option<&Backend> {
        active_backend(&self.servers)
    }

    /// How the active server's connection is, or `None` when there is none.
    fn status(&self) -> Option<&ConnectionStatus> {
        self.servers.active().map(|server| &server.status)
    }

    /// The active server's devices and which thread has which open.
    fn device_state(&self) -> &DeviceServiceState {
        self.servers
            .active()
            .map_or(&NOTHING_YET.1, |server| &server.device_state)
    }

    /// The id of the active server's machine, which a thread reference names.
    fn environment(&self) -> Option<&str> {
        let config = self.servers.active()?.config.as_ref()?;
        Some(config.environment.as_ref()?.environment_id.as_str())
    }

    /// What the sidebar calls each server, in their order.
    fn server_names(&self) -> Vec<(ServerKey, String)> {
        let labels: Vec<(&ServerKey, Option<&str>)> = self
            .servers
            .iter()
            .map(|(key, server)| {
                let label = server
                    .config
                    .as_ref()
                    .and_then(|config| config.environment.as_ref())
                    .and_then(|environment| environment.label.as_deref());
                (key, label)
            })
            .collect();
        let names = servers::names(&labels);
        self.servers.keys().cloned().zip(names).collect()
    }

    /// What the sidebar calls the server at `key`.
    fn server_name(&self, key: &ServerKey) -> Option<String> {
        self.server_names()
            .into_iter()
            .find(|(named, _)| named == key)
            .map(|(_, name)| name)
    }

    /// Does what a conversation, the thread's or the side chat's, asks.
    fn thread_view_event(
        &mut self,
        view: &Entity<ThreadView>,
        event: &ThreadViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = self;
        let side_pane = view == &this.side_view;
        if let (ThreadViewEvent::StartThread(_, _, thread, _), Some(project)) = (event, &this.draft)
        {
            // What the new thread's panel holds goes with the thread.
            this.panels.start(project.clone(), thread.clone());
        }
        match event {
            ThreadViewEvent::Dispatch(command) => this.send(command.clone(), cx),
            ThreadViewEvent::Send(..)
            | ThreadViewEvent::StartThread(..)
            | ThreadViewEvent::StartSubagent { .. }
                if this.hold_for_claude_sdk(event, window, cx) => {}
            ThreadViewEvent::Send(command, images, before) => {
                if let Some(backend) = this.backend() {
                    backend.dispatch_after(before.clone(), command.clone(), images.clone());
                }
            }
            ThreadViewEvent::StartThread(text, images, thread, message) => {
                this.start_thread(text, images.clone(), thread.clone(), message.clone(), cx)
            }
            ThreadViewEvent::StartSubagent {
                parent,
                command,
                text,
            } => this.start_new_subagent(parent, command, text, cx),
            ThreadViewEvent::StartWithoutProject => this.new_thread_without_project(true, cx),
            ThreadViewEvent::Answer(command, attached) => {
                if let Some(backend) = this.backend() {
                    backend.answer(command.clone(), attached.clone());
                }
            }
            ThreadViewEvent::LoadAttachment(id) => {
                if let Some(backend) = this.backend() {
                    backend.load_attachment(id.clone());
                }
            }
            ThreadViewEvent::OpenAttachment(id, name) => {
                if let Some(backend) = this.backend() {
                    backend.load_attachment(id.clone());
                    let owner = this.panels.on_screen().clone();
                    this.opening_attachments
                        .insert(id.clone(), (name.clone(), owner));
                }
            }
            ThreadViewEvent::FollowOutput(thread, item) => {
                if let Some(backend) = this.backend() {
                    backend.follow_output(thread.clone(), item.clone());
                }
            }
            ThreadViewEvent::Fork(thread, run) => this.fork(thread.clone(), run.clone(), cx),
            ThreadViewEvent::RunInTerminal(command) => this.run_in_terminal(command, window, cx),
            ThreadViewEvent::LoadOlder(thread, cursor) => {
                if let Some(backend) = this.backend() {
                    backend.load_older(thread.clone(), cursor.clone());
                }
            }
            ThreadViewEvent::FetchItem(thread, item) => {
                if let Some(backend) = this.backend() {
                    backend.get_turn_item(thread.clone(), item.clone());
                }
            }
            // The side chat pane offers none: the Changes tab shows the
            // turns of the thread on screen, which are not the side chat's.
            ThreadViewEvent::ShowChanges(_) if side_pane => {}
            ThreadViewEvent::ShowChanges(turn_count) => {
                this.open_changes(Some(Scope::Turn(*turn_count)), cx)
            }
            ThreadViewEvent::ContextUsageChanged => {
                if !side_pane && this.thread_panel_shows() {
                    cx.notify();
                }
            }
            ThreadViewEvent::SearchFiles(query) => {
                match (this.backend(), this.composer_folder()) {
                    (Some(backend), Some(cwd)) => backend.search_entries(cwd, query.clone()),
                    // A new thread without a project has no folder yet.
                    (Some(_), None) => view.update(cx, |view, cx| {
                        let none = SearchEntriesResult {
                            entries: Vec::new(),
                            truncated: false,
                        };
                        view.receive_files(query.clone(), Ok(none), cx)
                    }),
                    (None, _) => {}
                }
            }
            ThreadViewEvent::McpSignIn(target, notice_at) => {
                this.open_mcp_sign_in(target.clone(), notice_at.clone(), window, cx)
            }
            ThreadViewEvent::SideChat(parent, message) => {
                this.start_side_chat(parent.clone(), message.clone(), cx)
            }
        }
    }

    /// Redraws in the language the setting names, when it changed.
    fn relocalize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = text::locale(cx);
        if locale == self.state.locale() {
            return;
        }
        self.state.apply(Input::Language(locale));
        let keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
        for key in keys {
            if let Some(server) = self.servers.get_mut(&key) {
                server.name_no_project(locale);
            }
        }
        self.sidebar_epoch += 1;
        self.connect_form.relocalize(locale, window, cx);
        self.search.update(cx, |input, cx| {
            input.set_placeholder(sidebar_text(cx).search_placeholder, window, cx)
        });
        self.git.relocalize(
            tern_git_view::text::text(locale).search_branches,
            window,
            cx,
        );
        for picker in [
            &self.model_picker,
            &self.side_model_picker,
            &self.step_agent_picker,
        ] {
            picker.update(cx, |picker, cx| picker.relocalize(locale, window, cx));
        }
        // The one beside the thread shows its side chat, a subagent of it or
        // the new subagent it starts.
        for view in [&self.thread_view, &self.side_view] {
            view.update(cx, |view, cx| view.relocalize(locale, window, cx));
        }
        cx.notify();
    }

    /// Starts following `endpoint`'s server beside the others, and makes it
    /// the active one.
    /// Pairing again with the server on screen replaces its connection and
    /// closes the panels, so it asks first about their edits not saved.
    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        let again = self.servers.is_active(&ServerKey(endpoint.origin.clone()));
        let unsaved = if again {
            self.unsaved_shown(cx)
        } else {
            Vec::new()
        };
        self.ask_unsaved(
            unsaved,
            move |this, cx| {
                if let Some(key) = this.follow(endpoint, cx) {
                    this.switch_server(key, |_, _| {}, cx);
                }
            },
            cx,
        );
    }

    fn connection_error(&mut self, error: SharedString) {
        let message = if self.servers.is_empty() {
            &mut self.connect_form.error
        } else {
            &mut self.notice
        };
        if let Some(previous) = message
            && previous != &error
        {
            *previous = format!("{previous} {error}").into();
        } else {
            *message = Some(error);
        }
    }

    /// Starts following `endpoint`'s server beside the others, in place of
    /// one at the same origin.
    fn follow(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) -> Option<ServerKey> {
        let key = ServerKey(endpoint.origin.clone());
        let token = endpoint.bearer_token.clone();
        let started = Backend::start(
            endpoint,
            || tern_connections_view::front::route(key.origin(), cx),
            self.presence.presence.subscribe(),
        );
        self.finish_start(key, token, started, cx)
    }

    fn finish_start(
        &mut self,
        key: ServerKey,
        token: String,
        started: std::io::Result<(Backend, tokio::sync::mpsc::UnboundedReceiver<Event>)>,
        cx: &mut Context<Self>,
    ) -> Option<ServerKey> {
        let Ok((backend, mut events)) = started else {
            self.connection_error(l10n::strings(self.state.locale()).backend_failed.into());
            cx.notify();
            return None;
        };
        if self.servers.is_active(&key) {
            // Paired again: what the old session showed goes with it.
            self.leave_server(cx);
        }
        tern_devices::server::follow_state(&backend);
        #[cfg(target_os = "macos")]
        self.follow_mac_app(&key, &backend, cx);
        tern_terminal::server::follow(&backend);
        tern_preview::discovery::follow(&backend);
        tern_preview::automation::follow(&backend);
        let from = key.clone();
        let follow = cx.spawn(async move |this, cx| {
            // The events that wait together are applied in one update, and
            // the conversation rebuilds its rows once after them instead of
            // once per stream item. The limit keeps a flood from holding off
            // the next frame.
            const BATCH: usize = 256;
            let mut batch = Vec::with_capacity(BATCH);
            while events.recv_many(&mut batch, BATCH).await > 0 {
                let updated = this.update(cx, |this, cx| {
                    for event in batch.drain(..) {
                        this.receive(&from, event, cx);
                    }
                    this.thread_view.update(cx, |view, cx| view.flush_rows(cx));
                    this.side_view.update(cx, |view, cx| view.flush_rows(cx));
                });
                if updated.is_err() {
                    // The window is gone. Dropping `events` stops the backend.
                    break;
                }
            }
        });
        self.sidebar_epoch += 1;
        // Edits still waiting for this server go through the new connection,
        // as the one they had stops.
        self.rebind_file_saves(&key, &backend);
        // A server it replaces stops as its backend and events drop.
        self.servers.insert(
            key.clone(),
            Server {
                token,
                backend,
                status: ConnectionStatus::Connecting,
                shell: Shell::default(),
                notifier: Notifier::default(),
                notifier_timer: None,
                workflow_notifier: Default::default(),
                worker_notifier: Default::default(),
                limited_runs: Default::default(),
                config: None,
                usage_prompt: None,
                settings_revision: Default::default(),
                usage_reports: Default::default(),
                device_state: DeviceServiceState::default(),
                device_state_loaded: false,
                terminals: Default::default(),
                scheduled: ScheduledState::Loading,
                workflows: Default::default(),
                coordination: Default::default(),
                provider_setup: Default::default(),
                setup_watched: Vec::new(),
                card_refreshing: Default::default(),
                limits_refresh: Default::default(),
                limits_timer: None,
                reset_at: None,
                _reset_timer: None,
                _follow: follow,
            },
        );
        self.sync_node_lock(cx);
        cx.notify();
        Some(key)
    }

    /// Makes `key` the server the window works on.
    pub(super) fn switch_to(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        self.leave_server(cx);
        if self.servers.activate(key) {
            saved::set_active(key.origin());
        }
        self.enter_server(cx);
    }

    /// Lets go of what the window shows of the active server, whose ids mean
    /// nothing to another.
    fn leave_server(&mut self, cx: &mut Context<Self>) {
        // Side chats are the server's threads, and their ids mean nothing to
        // another.
        self.side_chats.clear();
        self._side_chat_wait = None;
        self.side_chat_asked = None;
        self.select(None, cx);
        self.picked.clear();
        self.draft = None;
        self.git.reset();
        self.reset_git();
        self.stashes = stash::ThreadStashes::default();
        self.launched = None;
        self.no_project = None;
        self.moving_from = None;
        self.undos.clear();
        self.regenerating.clear();
        self.archive = None;
        // The page lists the server it was opened on.
        self.listing = None;
        self.focus_before_listing = None;
        // The Workflows page goes on to the next server's runs, and tern does
        // not remember which was open on each.
        self.leave_workflows();
        self.error = None;
        self.message_search = None;
        self._search_wait = None;
        self.close_panels(cx);
        self.providers_refreshing = false;
        self.thread_view.update(cx, ThreadView::reset);
        self.side_view.update(cx, ThreadView::reset);
    }

    /// Shows what the active server sent.
    fn enter_server(&mut self, cx: &mut Context<Self>) {
        self.apply_config(cx);
        self.show_scheduled(cx);
        self.sync_docker(cx);
        self.sync_project_search(cx);
        self.sync_files_tabs(cx);
        self.sync_stashes(cx);
        self.search_messages(cx);
        if self.servers.is_empty() {
            // The form that adds a server shows there.
            self.workflows = None;
            self.focus_before_workflows = None;
        }
        self.show_workflows_anew(cx);
        cx.notify();
    }

    /// Takes in what the active server can run.
    fn apply_config(&mut self, cx: &mut Context<Self>) {
        let settings = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
            .map(|config| config.settings.clone());
        match settings {
            Some(settings) => {
                self.apply_providers(cx);
                self.show_settings(settings, cx);
            }
            None => {
                self.models.clear();
                self.no_rewind.clear();
                cx.set_global(ServerSettingsShown(None));
                crate::set_menus(cx);
            }
        }
        self.show_providers(cx);
        self.apply_draft_workspace_default();
        self.sync_rewind(cx);
        // `/side` asks the server to fork a side chat, which not every
        // server can.
        let side_chats = self.side_chat_support();
        let no_project = self.offers_no_project();
        self.thread_view.update(cx, |view, cx| {
            view.set_side_chat_support(side_chats);
            view.set_offers_no_project(no_project, cx);
        });
    }

    /// Whether the active server forks side chats, once it said so.
    fn side_chat_support(&self) -> Option<bool> {
        let environment = &self.server_config()?.environment;
        Some(
            environment
                .as_ref()
                .is_some_and(|environment| environment.capabilities.side_chats),
        )
    }

    /// Takes in the active server's providers: the models they offer and
    /// whether they can rewind.
    fn apply_providers(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
        else {
            return;
        };
        self.models = models::choices(config);
        self.no_rewind = config
            .providers
            .iter()
            .filter(|provider| provider.supports_conversation_rollback == Some(false))
            .map(|provider| provider.instance_id.clone())
            .collect();
        self.show_providers(cx);
        self.sync_rewind(cx);
    }

    /// Stops following the server at `key` and forgets what it sent.
    fn drop_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        let active = self.servers.is_active(key);
        if active {
            self.leave_server(cx);
        }
        // Dropping the backend and its events stops its thread.
        self.servers.remove(key);
        // The Usage page no longer lists it.
        self.refresh_usage(key, cx);
        let reason = t(cx).not_connected.to_owned();
        self.drop_claude_sdk_waits(key, reason, cx);
        alerts::dismiss(&[DismissToasts::Server(key.0.clone())], cx);
        self.sidebar_epoch += 1;
        if active {
            if let Some(next) = self.servers.active_key() {
                saved::set_active(next.origin());
            }
            self.enter_server(cx);
        }
        self.sync_node_lock(cx);
        cx.notify();
    }

    /// Moves focus to the sidebar's thread search.
    fn focus_thread_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_hidden = false;
        self.show_sidebar_tab(Tab::Threads);
        self.leave_page();
        self.search.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Opens a thread of any server, making its server the active one.
    pub(super) fn select_on(&mut self, thread: ServerThread, cx: &mut Context<Self>) {
        let ServerThread { server, id } = thread;
        self.switch_server(server, move |this, cx| this.select(Some(id), cx), cx);
    }

    /// Opens a new thread in a project of any server, making its server the
    /// active one, as upstream starts a thread where its project is.
    pub(super) fn new_thread_on(&mut self, project: ServerProject, cx: &mut Context<Self>) {
        let ServerProject { server, id } = project;
        self.switch_server(server, move |this, cx| this.new_thread(id, cx), cx);
    }

    fn select(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if thread.is_some() {
            // A thread picked in the sidebar takes the page's place.
            self.leave_page();
        }
        if self.selected == thread && self.draft.is_none() {
            return;
        }
        self.draft = None;
        self.selected = thread.clone();
        self.show_own_panel(cx);
        self.opened_subagent_title = None;
        self.subagents_fold = Default::default();
        self.visits = VisitTracker::default();
        self._pending_visit = None;
        let folder = self.thread_folder();
        self.thread_view.update(cx, |view, cx| {
            view.open(thread.clone(), cx);
            view.set_folder(folder, cx);
        });
        if let Some(backend) = self.backend() {
            backend.open_thread(thread);
        }
        self.track_visit(cx);
        self.sync_side_chats(cx);
        self.follow_device(cx);
        self.sync_player(cx);
        self.sync_rewind(cx);
        self.sync_shell_thread(cx);
        self.sync_pull_request(cx);
        self.sync_docker(cx);
        self.sync_project_search(cx);
        self.sync_files_tabs(cx);
        self.sync_stashes(cx);
        self.sync_git();
        self.sync_panel_terminals();
        cx.notify();
    }

    /// Opens the thread or the workflow run a clicked notification names, on
    /// its server, if that still has it. Old macOS notifications named only
    /// the thread.
    pub fn open_notified(&mut self, identifier: &str, cx: &mut Context<Self>) -> bool {
        if self.node_lock.is_some() {
            // The start screen, which says why it cannot open, is what there
            // is to see.
            return true;
        }
        if let Some(run) = ServerRun::from_key(identifier) {
            return self.open_notified_run(run, cx);
        }
        let thread = ServerThread::from_key(identifier);
        #[cfg(target_os = "macos")]
        let thread = thread.or_else(|| {
            let server = self.servers.active_key()?.clone();
            Some(ServerThread::new(server, ThreadId(identifier.to_owned())))
        });
        let Some(thread) = thread else {
            return false;
        };
        let listed = self
            .servers
            .get(&thread.server)
            .is_some_and(|server| server.shell.threads.iter().any(|row| row.id == thread.id));
        if !listed {
            return self.open_unlisted_worker(thread, cx);
        }
        // A server switch may wait for the user to save edits or be
        // cancelled. Only the successful switch consumes the notification.
        self.switch_server(
            thread.server,
            move |this, cx| {
                if this.shell().threads.iter().any(|row| row.id == thread.id) {
                    this.settings = None;
                    this.select(Some(thread.id), cx);
                    this.opened_alert(cx);
                }
            },
            cx,
        );
        true
    }

    /// Opens what a toast of the key `identifier` is about.
    pub fn open_toast(&mut self, identifier: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_notified(identifier, cx) {
            self.close_usage(window, cx);
            self.focus_before_settings = None;
            self.focus_handle.focus(window, cx);
            if !window.is_window_active() {
                window.activate_window();
            }
        }
    }

    /// How "Add project" picks a folder on the active server.
    fn folder_picker(&self) -> folders::Picker {
        // A debug build can list a local server's folders as a remote one's.
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FOLDER_BROWSER").is_some() {
            return folders::Picker::Server;
        }
        self.servers
            .active_key()
            .map_or(folders::Picker::Finder, |key| folders::picker(key.origin()))
    }

    /// Shows the settings in place of the sidebar and the thread, unless
    /// they are already shown.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let page = cx.new(|cx| SettingsPage::new(window, cx));
        let closes = cx.subscribe_in(&page, window, |this, _, event, window, cx| match event {
            SettingsEvent::Close => this.close_settings(window, cx),
        });
        self.focus_before_settings = window.focused(cx);
        page.update(cx, |page, cx| page.focus(window, cx));
        self.settings = Some((page, closes));
        cx.notify();
    }

    fn open_project_thread_defaults(
        &mut self,
        project: ServerProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.servers.is_active(&project.server) {
            return;
        }
        self.open_settings(window, cx);
        if let Some((page, _)) = &self.settings {
            page.update(cx, |page, cx| {
                page.show_project_thread_defaults(project, window, cx)
            });
        }
    }

    /// Goes back from the settings to where the user was.
    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        match self.focus_before_settings.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Records on the server that the user sees the selected thread, as its
    /// row changes.
    fn track_visit(&mut self, cx: &mut Context<Self>) {
        // A background shell update or a timer behind a page isn't a visit.
        if !self.window_active || !self.shows_conversation() {
            return;
        }
        let Some(thread) = self.selected_thread().cloned() else {
            return;
        };
        match self.visits.on_row(&thread, std::time::Instant::now()) {
            Visit::Send { visited_at, opened } => {
                self._pending_visit = None;
                let query = if opened {
                    self.visit_query.take()
                } else {
                    None
                };
                if let Some(backend) = self.backend() {
                    backend.dispatch(sidebar_command::visit(thread.id, visited_at, opened, query));
                }
            }
            Visit::Wait(delay) => {
                self._pending_visit = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |this, cx| this.track_visit(cx));
                }));
            }
            Visit::Nothing => {}
        }
    }

    /// Tells the thread view whether the selected thread's provider can
    /// rewind.
    fn sync_rewind(&mut self, cx: &mut Context<Self>) {
        let instance = self
            .selected_thread()
            .and_then(|thread| thread.model_selection.0.get("instanceId"))
            .and_then(|id| id.as_str());
        let supported = instance.is_none_or(|instance| !self.no_rewind.contains(instance));
        self.thread_view
            .update(cx, |view, cx| view.set_rewind_supported(supported, cx));
    }

    /// Keeps the server's settings where the menu bar reads them.
    fn show_settings(&mut self, settings: ServerSettings, cx: &mut Context<Self>) {
        cx.set_global(ServerSettingsShown(Some(settings)));
        self.show_providers(cx);
        // Whether the server runs workflows is among them.
        self.draw_workflows(cx);
        crate::set_menus(cx);
    }

    /// Turns the server's next-prompt suggestions on or off.
    fn toggle_suggestions(&mut self, cx: &mut Context<Self>) {
        let Some(ServerSettingsShown(Some(settings))) = cx.try_global::<ServerSettingsShown>()
        else {
            return;
        };
        self.set_suggestions(!settings.prompt_suggestions_enabled);
    }

    /// Asks the server to turn its next-prompt suggestions on or off. The
    /// menu and the settings page show it once the server confirms.
    fn set_suggestions(&mut self, on: bool) {
        if let Some(backend) = self.backend() {
            backend.update_settings(SettingsPatch {
                prompt_suggestions_enabled: Some(on),
                ..SettingsPatch::default()
            });
        }
    }

    /// Asks the server to change its settings. The menu and the settings
    /// page show the change once the server confirms.
    fn update_server_settings(&mut self, patch: SettingsPatch) {
        if let Some(backend) = self.backend() {
            backend.update_settings(patch);
        }
    }

    /// Tells the thread view about the selected thread as the shell has it.
    fn sync_shell_thread(&mut self, cx: &mut Context<Self>) {
        let thread = self.selected_thread().cloned();
        self.thread_view
            .update(cx, |view, cx| view.set_shell_thread(thread, cx));
    }

    /// The folder the selected thread works in: its worktree, else its
    /// project's folder.
    fn thread_folder(&self) -> Option<String> {
        let thread = self.selected_thread()?;
        tern_core::menus::thread_folder(thread, &self.shell().projects).map(str::to_owned)
    }

    /// Opens a link from the conversation: a thread an agent linked to in
    /// tern, a web page where the user chose to open links, an HTML file where
    /// the user chose to open those, any other file where the user chose to
    /// open files. Any other link, such as `mailto:`, goes to the system.
    /// `other_way`, for a shift-click, opens a web page or an HTML file the
    /// other way from the user's choice, for that click only; links to
    /// threads and other files open as they always do.
    pub fn open_link(
        &mut self,
        href: &str,
        other_way: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if thread_links::scheme_len(href.trim_start().as_bytes()).is_some() {
            if let Some(link) = thread_links::parse(href) {
                self.open_thread_link(link, window, cx);
            } else {
                self.error = Some(conversation_text(cx).thread_link_not_found.into());
                cx.notify();
            }
            return;
        }
        let folder = self.thread_folder();
        let Some(link) = file_links::parse(href, folder.as_deref()) else {
            let tab = prefs::get(cx).open_links_with.tab_for_click(
                href,
                other_way,
                tern_preview_view::host::SUPPORTED,
            );
            match tab {
                Some(page) => self.open_in_preview(page, window, cx),
                None => cx.open_url(href),
            }
            return;
        };
        if file_open::media_kind(&link.path) == Some(MediaKind::Html) {
            return self.open_html_link(link, folder, other_way, window, cx);
        }
        let path = std::path::Path::new(&link.path);
        match prefs::get(cx).open_files_with.for_file(path.exists()) {
            OpenWith::Tern => self.open_in_tern(link, folder, window, cx),
            OpenWith::DefaultApp => cx.open_with_system(path),
            OpenWith::Finder => cx.reveal_path(path),
            OpenWith::Browser => file_panel::open_in_browser(path, window, cx),
        }
    }

    /// Opens the thread a link names, on its server, or says it could not
    /// find it. A link that names a machine opens the thread on the server
    /// that runs there. When no server tern follows names that machine, or
    /// the link names none, the thread is looked for on the active server
    /// first, then on the others, since a thread's id names it on any of them.
    pub(super) fn open_thread_link(
        &mut self,
        link: ThreadLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lists = |server: &Server| server.shell.threads.iter().any(|row| row.id == link.thread);
        let on_machine = link.environment.as_deref().and_then(|environment| {
            self.servers.iter().find(|(_, server)| {
                server
                    .config
                    .as_ref()
                    .and_then(|config| config.environment.as_ref())
                    .is_some_and(|named| named.environment_id == environment)
            })
        });
        let server = match on_machine {
            Some((key, server)) => lists(server).then(|| key.clone()),
            None => self
                .servers
                .active_key()
                .filter(|key| self.servers.get(key).is_some_and(lists))
                .or_else(|| {
                    self.servers
                        .iter()
                        .find(|(_, server)| lists(server))
                        .map(|(key, _)| key)
                })
                .cloned(),
        };
        let Some(server) = server else {
            self.error = Some(conversation_text(cx).thread_link_not_found.into());
            cx.notify();
            return;
        };
        // The settings and the archive make way for it.
        self.settings = None;
        self.focus_before_settings = None;
        self.focus_handle.focus(window, cx);
        self.select_on(ServerThread::new(server, link.thread), cx);
    }

    fn selected_thread(&self) -> Option<&ThreadShell> {
        let selected = self.selected.as_ref()?;
        self.shell()
            .threads
            .iter()
            .find(|thread| &thread.id == selected)
    }

    fn status_text(&self, cx: &App) -> SharedString {
        match self.servers.active() {
            Some(server) => server_status(server, cx),
            None => t(cx).not_connected.into(),
        }
    }

    /// The conversation, drawn again only when it or the workspace changed,
    /// or its place did. A device's frames notify only the device's panel,
    /// and drawing every row's Markdown again for each made the whole window
    /// slow while a device showed.
    fn cached_thread_view(&self) -> impl IntoElement + use<> {
        self.thread_view
            .clone()
            .cached(StyleRefinement::default().size_full())
    }

    fn render_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = v_flex().flex_1().min_w_0().h_full();
        if self.servers.is_empty() {
            // The form narrows with the pane and keeps a margin from the
            // sidebar and the panel beside it, never drawing over them.
            return main
                .items_center()
                .justify_center()
                .px_6()
                .overflow_hidden()
                .child(render_connect(self, cx));
        }
        if let Some(project) = self.draft.as_ref().and_then(|draft| {
            self.shell()
                .projects
                .iter()
                .find(|project| &project.id == draft)
        }) {
            let _ = project;
            return main
                .child(div().flex_1().min_h_0().child(self.cached_thread_view()))
                .children(self.render_git_line(cx).map(|line| in_column(line, cx)));
        }
        if self.selected_thread().is_some() || self.opened_subagent_title.is_some() {
            let step_bar = self.render_step_bar(cx);
            // The pane starts at the window's top, over both bars.
            let above = match step_bar {
                Some(_) => look::TOP_BAR_HEIGHT + step_bar::HEIGHT,
                None => look::TOP_BAR_HEIGHT,
            };
            self.thread_view
                .update(cx, |view, _| view.above = px(above));
            return main
                .children(step_bar)
                .child(div().flex_1().min_h_0().child(self.cached_thread_view()));
        }
        let t = t(cx);
        let shell = self.shell();
        let (icon, message) = match self.status() {
            // Until the first snapshot lands there are no rows to choose from, and
            // the sidebar footer already says why.
            None => return main,
            Some(_) if !shell.synchronized => return main,
            Some(_) if self.has_no_projects() => return main.child(self.render_no_projects(cx)),
            Some(_) if shell.threads.is_empty() => (Lucide::MessagesSquare, t.no_threads_yet),
            Some(_) => (Lucide::MessagesSquare, t.select_a_thread),
        };
        main.child(look::empty_state(icon, message, None, cx))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(no_node) = self.node_lock.clone() {
            return self.render_locked(&no_node, window, cx);
        }
        let show_workspace = self.settings.is_none() && !self.page_shows();
        self.remember_panel_visibility(cx);
        self.follow_beside_tab(cx);
        self.follow_thread_resources(cx);
        self.follow_performance(cx);
        if show_workspace {
            self.restore_terminal_drawer();
            if let Some(place) = self.refocus_after_terminal.take() {
                self.refocus_terminal(place, window, cx);
            }
        }
        let tools = self
            .tool_panel_has_room()
            .then(|| self.render_tool_panel(window, cx))
            .flatten();
        let drawer = (show_workspace && self.selected_thread().is_some())
            .then(|| self.render_terminal_drawer(cx))
            .flatten();
        self.sync_previews(tools.is_some(), window, cx);
        self.report_previews(window, cx);
        let inspector = self.render_workflow_inspector(window, cx);
        let beside = tools.is_some() || inspector.is_some();
        let layout = self.arrange_docks(beside, drawer.is_some(), window, cx);
        // Only the thread's tools have tabs to put there.
        let title_tabs = layout.title_tabs_width().filter(|_| inspector.is_none());
        let conversation_visible = layout.fill.is_none();
        let title_bar = self.render_title_bar(title_tabs, window, cx);
        let sidebar = (self.settings.is_none() && !self.sidebar_hidden)
            .then(|| without_text(self.render_sidebar(window, cx)));
        let sidebar_edge = (self.settings.is_none() && !self.sidebar_hidden)
            .then(|| self.render_sidebar_edge(window, cx));
        // A separate window opens on the main window's display.
        self.floating.display = window.display(cx).map(|display| display.id());
        let conversation = (show_workspace && conversation_visible).then(|| {
            let main = self.render_main(cx).into_any_element();
            let conversation = self.with_player(main, cx);
            // The pinned thread card sits in the conversation's top right
            // corner, and the conversation keeps room for it. Only its list
            // goes on under the card, for its scrollbar at the edge.
            let card = self.render_pinned_thread_card(window, cx);
            let card_room = self.pinned_card_room(cx);
            self.thread_view
                .update(cx, |view, _| view.card_room = card_room);
            let (area, workspace) = (self.thread_panel_area.clone(), cx.entity_id());
            let conversation = div()
                .relative()
                .flex()
                .flex_1()
                .size_full()
                .min_w_0()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .pr(card_room)
                        .child(conversation),
                )
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            if area.replace(bounds).size != bounds.size {
                                tern_ui::redraw::after_frame(workspace, cx);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .children(card);
            conversation.into_any_element()
        });
        let main = (self.settings.is_none() && self.archive.is_none()).then(|| {
            let tools = tools.map(|content| {
                tern_panel_view::tabs::with_header(self, content, title_tabs.is_some(), cx)
            });
            let tools = tools.or(inspector);
            let page = self.render_workflows_page(cx);
            let listing = self.listing.as_ref().map(Self::render_listing);
            let center = page.or(listing).or(conversation);
            let center = center.map(|center| self.text_panes.draw(TextPane::Main, center));
            let tools = tools.map(|tools| self.text_panes.draw(TextPane::Tools, tools));
            let drawer = drawer
                .map(|drawer| without_text(div().size_full().child(drawer)).into_any_element());
            panel_docks::compose(self, layout, center, tools, drawer, cx)
        });
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::toggle_app_menu))
            .track_focus(&self.focus_handle)
            // Before anything in the panel sees the key, as it is the
            // shortcut's.
            .capture_key_down(
                cx.listener(|this, event, window, cx| this.close_tab_key_down(event, window, cx)),
            )
            .on_action(cx.listener(
                |this, _: &tern_panel_view::tabs::ClosePanelTab, window, cx| {
                    this.press_close_tab(window, cx)
                },
            ))
            .child(tern_ui::hover_card::window_exit_listener(cx.listener(
                |this, _, window, cx| hover::schedule_dismissal(this, window, cx),
            )))
            .child(self.presence.pointer_listener())
            .child(self.text_panes.listener())
            .on_action(cx.listener(|this, _: &NewThread, _, cx| this.new_thread_here(cx)))
            .on_action(cx.listener(|this, _: &NewThreadWithoutProject, _, cx| {
                this.new_thread_without_project(false, cx)
            }))
            .on_action(cx.listener(|this, _: &file_panel::CopyFilePath, _, cx| {
                this.file_action(FileAction::CopyPath, cx)
            }))
            .on_action(
                cx.listener(|this, _: &file_panel::CopyRelativeFilePath, _, cx| {
                    this.file_action(FileAction::CopyRelativePath, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::CopyFilePathWithLine, _, cx| {
                    this.file_action(FileAction::CopyPathWithLine, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &file_panel::RevealFile, _, cx| {
                this.file_action(FileAction::Reveal, cx)
            }))
            .on_action(
                cx.listener(|this, _: &file_panel::OpenFileWithDefaultApp, _, cx| {
                    this.file_action(FileAction::OpenWithDefaultApp, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::ToggleFilePreview, window, cx| {
                    this.toggle_file_preview(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::OpenFileInBrowserTab, window, cx| {
                    this.open_shown_file_in_browser_tab(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::ToggleWordWrap, window, cx| {
                    this.toggle_word_wrap(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::SaveFileCopy, _, cx| this.save_file_copy(cx)),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::OpenInEditor, _, cx| this.open_in_editor(cx)),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::SaveFile, _, cx| this.save_active_file(cx)),
            )
            .on_action(
                cx.listener(|this, _: &file_panel::OverwriteFile, _, cx| this.overwrite_file(cx)),
            )
            .on_action(cx.listener(|this, _: &file_panel::ReloadFile, _, cx| this.reload_file(cx)))
            .on_action(cx.listener(|this, _: &AddServer, window, cx| add_server(this, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.open_palette(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleFilePicker, window, cx| {
                this.open_file_picker(window, cx)
            }))
            .on_action(cx.listener(|this, _: &PreviousThread, _, cx| this.step_thread(-1, cx)))
            .on_action(cx.listener(|this, _: &NextThread, _, cx| this.step_thread(1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_hidden = !this.sidebar_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleChanges, _, cx| this.toggle_changes(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleThreadPanel, _, cx| this.toggle_thread_panel(cx)),
            )
            .on_action(cx.listener(|this, _: &FloatScreen, _, cx| this.float_screen(cx)))
            .map(|this| {
                #[cfg(target_os = "macos")]
                let this = this.on_action(cx.listener(
                    |this, _: &tern_devices_view::mac_app_panel::ToggleMacApp, window, cx| {
                        this.toggle_mac_app(window, cx)
                    },
                ));
                this
            })
            .on_action(cx.listener(|this, _: &TogglePullRequest, window, cx| {
                this.toggle_pull_request(window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenPullRequests, window, cx| {
                this.toggle_listing(listings::ListingKind::Pulls, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenIssues, window, cx| {
                this.toggle_listing(listings::ListingKind::Issues, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &OpenWorkflows, window, cx| {
                    this.toggle_workflows(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenUsage, window, cx| this.toggle_usage(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleDocker, _, cx| this.toggle_docker(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleDevices, window, cx| this.toggle_devices(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &NewTerminal, window, cx| this.new_terminal_here(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseTerminal, window, cx| {
                this.close_active_terminal(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextTerminal, window, cx| this.step_terminal(1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviousTerminal, window, cx| {
                this.step_terminal(-1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleProjectSearch, window, cx| {
                this.toggle_project_search(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ToggleSourceControl, _, cx| this.toggle_source_control(cx)),
            )
            .on_action(cx.listener(|this, _: &StashChanges, window, cx| this.ask_stash(window, cx)))
            .on_action(cx.listener(|this, _: &CopyPullRequestNumber, _, cx| {
                this.copy_pull_request_number(cx)
            }))
            .on_action(
                cx.listener(|this, _: &OpenPullRequestInNewThread, window, cx| {
                    this.open_checkout_dialog(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &TogglePin, _, cx| this.toggle_pin(cx)))
            .on_action(cx.listener(|this, _: &RegenerateTitle, _, cx| {
                if let Some(thread) = this.selected.clone() {
                    this.regenerate_title(thread, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSettle, _, cx| this.toggle_settle(cx)))
            .on_action(cx.listener(|this, _: &JumpToThread1, _, cx| this.jump_to_thread(0, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread2, _, cx| this.jump_to_thread(1, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread3, _, cx| this.jump_to_thread(2, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread4, _, cx| this.jump_to_thread(3, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread5, _, cx| this.jump_to_thread(4, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread6, _, cx| this.jump_to_thread(5, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread7, _, cx| this.jump_to_thread(6, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread8, _, cx| this.jump_to_thread(7, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread9, _, cx| this.jump_to_thread(8, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleSuggestions, _, cx| this.toggle_suggestions(cx)),
            )
            .on_action(cx.listener(|this, _: &UndoThreadAction, _, cx| this.undo_thread_action(cx)))
            .on_action(cx.listener(|this, _: &ToggleModelPicker, window, cx| {
                this.toggle_picker(Picker::Model, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleModePicker, window, cx| {
                this.toggle_picker(Picker::Mode, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleWorkspacePicker, window, cx| {
                this.toggle_picker(Picker::Workspace, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleBranchPicker, window, cx| {
                this.toggle_branch_picker(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &UsePreviousWorktree, _, cx| this.use_previous_worktree(cx)),
            )
            .on_action(cx.listener(|this, _: &SteerQueued, _, cx| {
                this.thread_view.update(cx, |view, cx| view.steer_next(cx))
            }))
            .on_action(
                cx.listener(|this, _: &FindThread, window, cx| {
                    this.focus_thread_search(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FindInThread, window, cx| this.find_in_thread(window, cx)),
            )
            // A drag on the floating player ends wherever it is let go.
            .on_drop(
                cx.listener(|this, _: &mini_player::PlayerDrag, _, cx| this.end_player_drag(cx)),
            )
            .size_full()
            .bg(cx.theme().background)
            .child(title_bar)
            .map(|this| match &self.settings {
                Some((page, _)) => this.child(div().flex_1().min_h_0().child(page.clone())),
                None => this.child(
                    h_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .children(sidebar)
                        .map(|this| match &self.archive {
                            Some(archive) => this.child(archive.clone()),
                            None => this.children(main.map(|shown| {
                                div().flex_1().min_w_0().min_h_0().h_full().child(shown)
                            })),
                        })
                        .children(sidebar_edge)
                        .on_drag_move(cx.listener(
                            |this, event: &DragMoveEvent<DockResize>, _, cx| {
                                panel_docks::drag_edge(this, event, cx)
                            },
                        ))
                        .on_drop(cx.listener(|this, drag: &DockResize, window, cx| {
                            panel_docks::end_drag(this, drag, window, cx)
                        }))
                        .on_drag_move(cx.listener(
                            |this, event: &DragMoveEvent<files::FilesPaneResize>, _, cx| {
                                this.drag_files_pane(event.event.position.x, cx)
                            },
                        ))
                        .on_drop(cx.listener(|this, _: &files::FilesPaneResize, _, cx| {
                            this.files_pane_dragged = false;
                            this.keep_files_tab(None, cx);
                            cx.notify();
                        }))
                        .on_drag_move(cx.listener(
                            |this, event: &DragMoveEvent<SidebarResize>, window, cx| {
                                this.drag_sidebar_edge(event.event.position.x, window, cx)
                            },
                        ))
                        .on_drop(cx.listener(|this, _: &SidebarResize, window, cx| {
                            this.end_sidebar_drag(window, cx)
                        }))
                        .on_drag_move(cx.listener(
                            |this, event: &DragMoveEvent<mini_player::PlayerDrag>, _, cx| {
                                this.drag_player(event.event.position, cx)
                            },
                        )),
                ),
            })
            .children(self.render_file_notice(cx))
            .children(self.listing_link_menu.as_ref().map(LinkMenu::render))
            // Over everything else, as upstream's `AppRouteModal`.
            .children(
                self.usage
                    .as_ref()
                    .map(|page| tern_usage_view::page::overlay(page, window, cx)),
            )
            .children(crate::perf::frame_probe())
            .into_any_element()
    }
}

/// The settings of the server tern follows, once it sent them.
#[derive(Default)]
pub struct ServerSettingsShown(pub Option<ServerSettings>);

impl Global for ServerSettingsShown {}

/// Lets a link clicked in the conversation reach the workspace, which knows
/// the thread's folder and where files open.
pub struct Links(pub WeakEntity<Workspace>);

impl Global for Links {}

/// Turns the server's next-prompt suggestions on or off, from outside the
/// main window.
pub fn set_suggestions(on: bool, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, _| workspace.set_suggestions(on));
}

/// Whether the server on screen is this Mac's own, whose settings say what
/// agents may do with the Mac app tab.
pub fn on_local_server(cx: &App) -> bool {
    let local = tern_connections_view::local::local_origin(cx);
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
        .is_some_and(|workspace| {
            workspace
                .read(cx)
                .servers
                .active_key()
                .is_some_and(|key| key.origin() == local)
        })
}

/// The backend of this Mac's server while tern is connected to it, whichever
/// server is on screen. This Mac's server is the one tern runs here, on the
/// user's own account, apart from the saved servers on other computers.
pub(crate) fn local_backend(cx: &App) -> Option<Backend> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?.read(cx);
    let local = ServerKey(tern_connections_view::local::local_origin(cx));
    let server = workspace.servers.get(&local)?;
    (server.status == ConnectionStatus::Connected).then(|| server.backend.clone())
}

/// Changes the server's settings, from outside the main window.
pub fn update_server_settings(patch: SettingsPatch, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, _| workspace.update_server_settings(patch));
}

/// The connected server whose source-control settings are on screen.
pub(crate) fn source_control_backend(cx: &App) -> Option<(ServerKey, Backend)> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?.read(cx);
    if workspace.status() != Some(&ConnectionStatus::Connected) {
        return None;
    }
    Some((
        workspace.servers.active_key()?.clone(),
        workspace.backend()?.clone(),
    ))
}

/// The connected server and the model catalog already used by its composer.
pub(crate) fn new_thread_settings(cx: &App) -> Option<(&ServerKey, &ServerConfig, &[ModelChoice])> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?.read(cx);
    if workspace.status() != Some(&ConnectionStatus::Connected) {
        return None;
    }
    Some((
        workspace.servers.active_key()?,
        workspace.server_config()?,
        &workspace.models,
    ))
}

pub(crate) fn project_thread_settings<'a>(
    target: &ServerProject,
    cx: &'a App,
) -> Option<&'a tern_protocol::shell::ProjectShell> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?.read(cx);
    if !workspace.servers.is_active(&target.server) {
        return None;
    }
    workspace
        .shell()
        .projects
        .iter()
        .find(|project| project.id == target.id)
}

/// What the menu of a link in the conversation offers.
pub fn link_menu(href: &str, cx: &App) -> Vec<LinkItem> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
        .map_or_else(
            || tern_conversation::file_links::link_items(None, None, false),
            |workspace| workspace.read(cx).link_menu(href),
        )
}

/// Does what an item of a link's menu says.
pub fn act_on_link(href: &str, item: LinkItem, window: &mut Window, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, cx| {
        workspace.act_on_link(href, item, window, cx)
    });
}

/// Opens a link clicked in the conversation or composer, a web page the
/// other way from the user's choice when `other_way` (a shift-click).
pub fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        if thread_links::scheme_len(href.trim_start().as_bytes()).is_none() {
            cx.open_url(href);
        }
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, cx| {
        workspace.open_link(href, other_way, window, cx)
    });
}

/// Something that failed, as the sidebar says it.
#[derive(Debug, Clone)]
struct Failure {
    attempt: Attempt,
    reason: SharedString,
    /// The server that refused it, unless it is the one on screen.
    server: Option<SharedString>,
}

impl Failure {
    fn says(&self, cx: &App) -> String {
        let failed = tern_composer_view::text::t(cx).failed(self.attempt, &self.reason);
        match &self.server {
            Some(server) => format!("{server}: {failed}"),
            None => failed,
        }
    }
}

impl From<SharedString> for Failure {
    /// A failure of something that was neither a message nor a change.
    fn from(reason: SharedString) -> Self {
        Self {
            attempt: Attempt::Action,
            reason,
            server: None,
        }
    }
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        SharedString::from(reason).into()
    }
}

impl From<&'static str> for Failure {
    fn from(reason: &'static str) -> Self {
        SharedString::from(reason).into()
    }
}

/// Sends `command` through the workspace's backend.
fn dispatch(workspace: &WeakEntity<Workspace>, command: Command, cx: &mut App) {
    // The workspace outlives its sidebar and dialogs.
    let _ = workspace.update(cx, |workspace, cx| workspace.dispatch(command, cx));
}

/// A picker in the top bar that a shortcut opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picker {
    Model,
    /// The runtime mode, which upstream calls permissions.
    Mode,
    /// Where a new thread works.
    Workspace,
}

/// Which conversation a composer's controls are for: the main view's, or
/// the one beside it in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Main,
    Beside,
}

/// What a composer's pickers change.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Thread(ThreadId),
    /// The new thread about to start in this project.
    Draft(ProjectId),
    /// The new subagent about to start from this thread.
    NewSubagent(ThreadId),
}

/// `content` in the column the composer is in, as far in from the
/// conversation's sides as the composer is.
fn in_column(content: AnyElement, cx: &App) -> Div {
    in_lane(content, column_width(cx)).px(GUTTER)
}

/// The shell of the active server among `servers`, apart from the rest of
/// the workspace.
fn active_shell(servers: &Servers<Server>) -> &Shell {
    servers
        .active()
        .map_or(&NOTHING_YET.0, |server| &server.shell)
}

/// The backend of the active server among `servers`, apart from the rest of
/// the workspace.
fn active_backend(servers: &Servers<Server>) -> Option<&Backend> {
    servers.active().map(|server| &server.backend)
}

/// How `server`'s connection is, in words.
fn server_status(server: &Server, cx: &App) -> SharedString {
    let t = t(cx);
    match &server.status {
        ConnectionStatus::Connecting => t.connecting.into(),
        ConnectionStatus::Connected if server.shell.synchronized => t.connected.into(),
        ConnectionStatus::Connected => t.loading_threads.into(),
        ConnectionStatus::Disconnected(reason) => (t.disconnected_retrying)(reason).into(),
        ConnectionStatus::Unauthorized | ConnectionStatus::Unencrypted => t.not_connected.into(),
    }
}

/// The color of the dot beside a server's name.
fn status_color(server: &Server, cx: &App) -> Hsla {
    let theme = cx.theme();
    match &server.status {
        ConnectionStatus::Connected if server.shell.synchronized => theme.success,
        ConnectionStatus::Connecting | ConnectionStatus::Connected => theme.warning,
        ConnectionStatus::Disconnected(_)
        | ConnectionStatus::Unauthorized
        | ConnectionStatus::Unencrypted => theme.danger,
    }
}
