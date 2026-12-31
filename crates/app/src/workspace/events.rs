//! What the backend reports, applied to the workspace.

use super::*;
use tern_devices::server::DeviceEvent;
#[cfg(target_os = "macos")]
use tern_devices::server::MacAppEvent;
use tern_preview::discovery::PreviewEvent;
use tern_protocol::preview_automation::RequestItem;
use tern_protocol::shell::ShellStreamItem;
use tern_protocol::thread::{ThreadChange, ThreadStreamItem};
use tern_terminal::server::TerminalEvent;

use super::route::route;
use crate::state::Out;

/// What comes over one server's channel, by the source that sent it. Each source
/// is given a [`Sink`](tern_backend::Sink) for its variant as the window starts
/// following the server.
pub(super) enum Incoming {
    /// Boxed: it is much larger than the others.
    Backend(Box<Event>),
    Terminal(TerminalEvent),
    Device(DeviceEvent),
    /// What agents ask of the Mac app tab, from this Mac's server alone.
    #[cfg(target_os = "macos")]
    MacApp(MacAppEvent),
    /// The local servers the browser offers.
    Preview(PreviewEvent),
    /// What agents ask of the browser tabs.
    PreviewRequest(RequestItem),
}

/// One server's channel. It ends once every source has gone.
pub(super) type Channel = (
    tokio::sync::mpsc::UnboundedSender<Incoming>,
    tokio::sync::mpsc::UnboundedReceiver<Incoming>,
);

impl Workspace {
    /// Applies what came over the channel of the server at `from`: the state
    /// takes its part first, then the old code what is left, and what the state's
    /// part leads to comes last.
    pub(super) fn take_in(&mut self, from: &ServerKey, incoming: Incoming, cx: &mut Context<Self>) {
        if !self.servers.contains(from) {
            // A server removed meanwhile.
            return;
        }
        let Out { effects, refused } = match route(&incoming, self.servers.is_active(from)) {
            Some(input) => {
                cx.notify();
                self.state.apply(input, cx.background_executor().now())
            }
            None => Out::nothing(),
        };
        match incoming {
            Incoming::Backend(event) => self.receive_backend(from, *event, refused, cx),
            Incoming::Terminal(event) => match event {
                // A terminal keeps running while its server or thread is not on screen.
                TerminalEvent::Attach {
                    thread,
                    terminal,
                    event,
                    read,
                } => {
                    self.receive_terminal(from, thread, terminal, event, cx);
                    // The screen has the output now; the backend may read on.
                    drop(read);
                }
                TerminalEvent::FolderMissing {
                    thread,
                    terminal,
                    folder,
                    message,
                } => self.terminal_folder_missing(from, thread, terminal, &folder, message, cx),
                TerminalEvent::Metadata(event) => self.receive_terminal_metadata(from, event, cx),
            },
            Incoming::Device(event) => {
                self.receive_device(from, self.servers.is_active(from), event, cx)
            }
            #[cfg(target_os = "macos")]
            Incoming::MacApp(event) => self.receive_mac_app(from, event, cx),
            Incoming::Preview(event) => self.receive_preview(from, event, cx),
            Incoming::PreviewRequest(item) => self.receive_preview_request(from, item, cx),
        }
        for effect in effects {
            self.carry_out(effect, cx);
        }
    }

    /// Applies what the server at `from` reported, or what comes to the same.
    pub(super) fn receive(&mut self, from: &ServerKey, event: Event, cx: &mut Context<Self>) {
        self.take_in(from, Incoming::Backend(Box::new(event)), cx);
    }

    /// Applies what the state left of `event`, from the server at `from`. Only
    /// the active server's news reaches the conversation and the panels; the
    /// others keep their rows and connection for the sidebar. `refused` is
    /// where the user did what the server refused, if the state knew.
    fn receive_backend(
        &mut self,
        from: &ServerKey,
        event: Event,
        refused: Option<Origin>,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers.is_active(from);
        let Some(server) = self.servers.get_mut(from) else {
            // A server removed meanwhile.
            return;
        };
        let Some(Run { old, .. }) = self.runs.of_mut(server) else {
            return;
        };
        let event = match event {
            Event::Status(ConnectionStatus::Unauthorized) => {
                // The token will not work again: the server has to be paired anew.
                let local = from.origin() == tern_connections_view::local::local_origin(cx);
                let token = (!local).then(|| server.token.clone());
                let name = self
                    .server_names()
                    .into_iter()
                    .find(|(key, _)| key == from)
                    .map(|(_, name)| name)
                    .unwrap_or_default();
                self.drop_server(from, cx);
                let t = servers_text(cx);
                if self.servers.is_empty() {
                    self.connect_form.error = Some(t.session_rejected.into());
                } else {
                    self.notice = Some((t.server_session_rejected)(&name).into());
                }
                if let Some(token) = token {
                    let from = from.clone();
                    let origin = from.origin().to_owned();
                    let removal = cx
                        .background_executor()
                        .spawn(async move { saved::remove_if_token(&origin, &token) });
                    cx.spawn(async move |this, cx| {
                        if let Err(error) = removal.await {
                            let _ = this.update(cx, |this, cx| {
                                this.rejected_cleanup_failed(&from, &name, &error, cx);
                            });
                        }
                    })
                    .detach();
                } else {
                    // tern runs this Mac's server, so it adds it again.
                    tern_connections_view::local::add_local(self, cx);
                }
                cx.notify();
                return;
            }
            Event::Status(status) => {
                let connected = status == ConnectionStatus::Connected;
                let connection_changed =
                    connected != (server.status == ConnectionStatus::Connected);
                // The next connection sends the open thread again from a snapshot.
                if active && status == ConnectionStatus::Connecting {
                    self.thread_view.update(cx, ThreadView::reset);
                    self.side_view.update(cx, ThreadView::reset);
                }
                if !connected {
                    alerts::dismiss(&[DismissToasts::Server(from.0.clone())], cx);
                    old.usage_prompt = None;
                    old.limits_timer = None;
                    old.notifier.pause();
                    old.workflow_notifier.threads_sent(false);
                    old.notifier_timer = None;
                }
                // The Usage page shows how each server's connection stands.
                let unencrypted = status == ConnectionStatus::Unencrypted;
                let usage_changed =
                    connection_changed || unencrypted || status == ConnectionStatus::Unauthorized;
                old.workflows.status(&status);
                old.coordination.status(&status);
                server.status = status;
                self.sidebar_epoch += 1;
                if active {
                    if self.status() != Some(&ConnectionStatus::Connected) {
                        self.forget_git_reads();
                    }
                    // Whether a change can reach the server shows on the AI services.
                    self.show_providers(cx);
                    if connection_changed && let Some(listing) = &self.listing {
                        listing.refresh(cx);
                    }
                    self.draw_workflows(cx);
                }
                // The Usage page reads every server it sums, not only the
                // active one.
                if usage_changed {
                    self.refresh_usage(from, cx);
                }
                if unencrypted {
                    // It stays in the list, and the notice says why it will
                    // not connect: tern does not try again on its own.
                    let name = self.server_name(from).unwrap_or_default();
                    let error = (servers_text(cx).server_unencrypted)(&name);
                    self.connection_error(error.into());
                }
                cx.notify();
                return;
            }
            Event::Shell(item) => {
                let project_change = matches!(
                    item,
                    ShellStreamItem::Snapshot { .. }
                        | ShellStreamItem::ProjectUpdated { .. }
                        | ShellStreamItem::ProjectRemoved { .. }
                );
                if matches!(item, ShellStreamItem::Synchronized) {
                    old.workflow_notifier.threads_sent(true);
                }
                let folders: Vec<_> = if project_change {
                    let projects = server.shell.projects.iter();
                    projects
                        .map(|project| (project.id.clone(), project.workspace_root.clone()))
                        .collect()
                } else {
                    Vec::new()
                };
                let changed = server.shell.apply(item);
                if project_change {
                    server.name_no_project(self.state.locale());
                }
                if server.shell.synchronized {
                    static SYNCED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
                    crate::perf::mark_once(&SYNCED, || {
                        format!("sidebar filled, {} threads", server.shell.threads.len())
                    });
                }
                // A thread that is gone takes its floating player along.
                let present: Option<std::collections::HashSet<ThreadId>> =
                    (changed && server.shell.synchronized).then(|| {
                        server
                            .shell
                            .threads
                            .iter()
                            .map(|thread| thread.id.clone())
                            .collect()
                    });
                self.follow_project_folders(from, folders, cx);
                self.sidebar_epoch += 1;
                // Any server's thread can notify, as its row changes.
                self.tell_of_threads(from, Timestamp::now(), cx);
                self.tell_of_steps(from, cx);
                self.claude_runs_changed(from, cx);
                if let Some(present) = &present {
                    self.drop_players_of_gone_threads(from, present);
                }
                if active {
                    if changed && project_change {
                        self.apply_draft_workspace_default();
                        self.sync_draft_refs(cx);
                        self.read_workflow(cx);
                        if let Some((page, _)) = &self.settings {
                            page.update(cx, SettingsPage::project_thread_defaults_changed);
                        }
                    }
                    // An unarchive or a delete shows here first. The archive
                    // has no stream of its own, so read it again.
                    if changed && self.archive.is_some() {
                        self.read_archive(cx);
                    }
                    self.prune_picked();
                    self.sync_shell_thread(cx);
                    self.open_launched(cx);
                    self.open_no_project(cx);
                    self.sync_started_subagents(cx);
                    self.sync_side_chats(cx);
                    self.settle_regenerations();
                    self.track_visit(cx);
                    self.sync_pull_request(cx);
                    self.sync_docker(cx);
                    self.sync_project_search(cx);
                    self.sync_files_tabs(cx);
                    self.sync_stashes(cx);
                    self.sync_git();
                    if let Some(selected) = &self.selected
                        && self.opened_subagent_title.is_none()
                        && !self
                            .shell()
                            .threads
                            .iter()
                            .any(|thread| &thread.id == selected)
                    {
                        self.select(None, cx);
                    }
                    if changed {
                        self.drop_gone_panels(cx);
                    }
                }
                // Once a gone thread is off the screen.
                if let Some(present) = &present {
                    self.drop_gone_panel_sizes(from, present, cx);
                }
                cx.notify();
                return;
            }
            #[cfg_attr(not(debug_assertions), allow(unused_mut))]
            Event::Config(mut config) => {
                #[cfg(debug_assertions)]
                tern_providers::debug_limits::add(&mut config.providers);
                old.remember_usage(&config.providers);
                server.note_settings();
                old.check_usage_prompt(&config.settings);
                old.check_limits_prompt(&config.providers);
                old.workflows.config(&config);
                old.coordination.config(&config);
                server.config = Some(config);
                server.name_no_project(self.state.locale());
                self.tell_of_workflows(from, cx);
                self.tell_of_workers(from, cx);
                self.sync_model_options(from);
                self.limits_arrived(from, cx);
                self.sidebar_epoch += 1;
                if active {
                    self.apply_config(cx);
                    self.read_workflow(cx);
                    self.draw_workflows(cx);
                }
                // The server's name may have come with it.
                cx.notify();
                return;
            }
            #[cfg_attr(not(debug_assertions), allow(unused_mut))]
            Event::Providers(mut providers) => {
                #[cfg(debug_assertions)]
                tern_providers::debug_limits::add(&mut providers);
                old.remember_usage(&providers);
                old.check_limits_prompt(&providers);
                if let Some(config) = &mut server.config {
                    config.providers = providers;
                    self.limits_arrived(from, cx);
                    self.sidebar_epoch += 1;
                    if active {
                        self.apply_providers(cx);
                    }
                }
                cx.notify();
                return;
            }
            Event::Settings(settings) => {
                server.note_settings();
                old.check_usage_prompt(&settings);
                if let Some(config) = &mut server.config {
                    config.settings = settings.clone();
                }
                if active {
                    // Hidden models and the user's order are settings.
                    self.apply_providers(cx);
                    self.show_settings(settings, cx);
                    self.apply_draft_workspace_default();
                    cx.notify();
                }
                // A provider's usage access is a setting, on any server the
                // Usage page sums.
                self.refresh_usage(from, cx);
                return;
            }
            Event::ScheduledTasks(list) => {
                old.scheduled = ScheduledState::Loaded(list);
                if active {
                    self.show_scheduled(cx);
                }
                return;
            }
            Event::Workflows(event) => {
                old.workflows.receive(event);
                self.recheck_workflows(from, cx);
                // Any server's runs can notify, as the page shows one's.
                self.tell_of_workflows(from, cx);
                if active {
                    self.read_workflow(cx);
                    self.draw_workflows(cx);
                    // The thread panel says how the thread's run stands.
                    cx.notify();
                }
                return;
            }
            Event::Coordination(event) => {
                old.coordination.receive(event);
                self.tell_of_workers(from, cx);
                if active {
                    self.draw_workflows(cx);
                }
                return;
            }
            Event::ProviderAuth(instance, state) => {
                self.receive_setup(from, instance, Some(state), None, cx);
                return;
            }
            Event::ProviderInstall(instance, state) => {
                self.receive_setup(from, instance, None, Some(state), cx);
                return;
            }
            Event::ScheduledTasksUnavailable => {
                old.scheduled = ScheduledState::Unavailable;
                if active {
                    self.show_scheduled(cx);
                }
                return;
            }
            // The file picker asked the server it opened for.
            Event::Entries { cwd, query, result } => {
                if let Some(picker) = self.file_picker.upgrade() {
                    let (cwd, query, result) = (cwd.clone(), query.clone(), result.clone());
                    picker.update(cx, |picker, cx| picker.receive(cwd, query, result, cx));
                }
                // The composer's `@` menu asked for the folder on screen.
                if active && self.composer_folder().as_ref() == Some(&cwd) {
                    if self.side_view.read(cx).open_thread().is_some() {
                        self.side_view.update(cx, |view, cx| {
                            view.receive_files(query.clone(), result.clone(), cx)
                        });
                    }
                    self.thread_view
                        .update(cx, |view, cx| view.receive_files(query, result, cx));
                }
                return;
            }
            // A refresh ends on the server it ran on, whichever is on screen.
            Event::LimitsRefreshed(result) => {
                self.limits_refreshed(from, result, active, cx);
                return;
            }
            // What a server refused shows whichever is on screen.
            Event::SendFailed(message, thread, reason) => {
                self.send_refused(from, &message, &thread, reason, cx);
                return;
            }
            Event::CommandFailed(request, reason) => {
                self.command_refused(from, request, reason, refused, cx);
                return;
            }
            // The rest is about what the window works on, which is the
            // active server's. Another server's is out of date.
            _ if !active => return,
            event => event,
        };
        match event {
            // The conversation redraws itself. The panel also reads agent
            // records. Each conversation takes its own thread's.
            Event::Thread(thread, item) => {
                let lineage_changed = self.selected.as_ref() == Some(&thread)
                    && self.thread_panel_shows()
                    && (matches!(&item, ThreadStreamItem::Snapshot { .. })
                        || matches!(&item, ThreadStreamItem::Event { event, .. }
                            if matches!(&event.change, ThreadChange::Subagent(_))));
                let view = self.view_of(&thread, cx);
                view.update(cx, |view, cx| view.apply(&thread, item, cx));
                if lineage_changed {
                    cx.notify();
                }
                return;
            }
            Event::ThreadClosed(thread, reason) => {
                let view = self.view_of(&thread, cx);
                view.update(cx, |view, cx| view.close(&thread, reason, cx));
                return;
            }
            Event::ProvidersRefreshed(result) => self.providers_refreshed(result, cx),
            Event::ResetCreditUsed(result) => self.reset_credit_used(result, cx),
            Event::PromptSuggestion(thread, suggestion) => {
                self.thread_view
                    .update(cx, |view, cx| view.set_suggestion(&thread, suggestion, cx));
            }
            Event::ContentsFound { ticket, result } => {
                self.contents_found(ticket, result, cx);
                return;
            }
            Event::FileRead {
                cwd,
                path,
                line,
                result,
            } => {
                let owner = self.take_reader(&cwd, &path, line);
                match result {
                    Ok(file) => self.on_panel_of(owner, cx, |this, cx| {
                        let panel = this.read_file_panel(from, &cwd, path.clone(), line, &file, cx);
                        this.open_file(path, panel, cx);
                    }),
                    Err(error) => self.file_read_failed(path, line, error, owner, cx),
                }
            }
            Event::MediaBytes(path, result) => {
                self.media_bytes(path, result, cx);
                return;
            }
            Event::MediaUrl(path, result) => self.media_url(path, result, cx),
            Event::SearchResults(query, matches) => {
                // A slower answer for an older query is out of date.
                let current = search::server_query(&self.search.read(cx).value());
                if current.as_ref() == Some(&query) {
                    self.message_search = Some((query, matches));
                }
            }
            Event::CommandOutput(thread, item, frame) => {
                let view = self.view_of(&thread, cx);
                view.update(cx, |view, cx| {
                    view.command_output(&thread, item, &frame, cx)
                });
                return;
            }
            Event::TurnDiff {
                thread,
                range,
                result,
            } => {
                // Each takes only what it asked for, on screen or not.
                for (panel, _) in self.all_panels().filter_map(|own| own.changes.as_ref()) {
                    panel.update(cx, |panel, cx| {
                        panel.receive(&thread, range, result.clone(), cx)
                    });
                }
                return;
            }
            Event::OlderPage {
                thread,
                cursor,
                result,
            } => {
                let view = self.view_of(&thread, cx);
                view.update(cx, |view, cx| view.older_page(&thread, &cursor, result, cx));
                return;
            }
            Event::AttachmentBytes(id, result) => {
                if let Some((name, owner)) = self.opening_attachments.remove(&id) {
                    self.attachment_opened(name, result, owner, cx);
                } else {
                    // Either conversation may show the image.
                    if self.side_view.read(cx).open_thread().is_some() {
                        self.side_view.update(cx, |view, cx| {
                            view.attachment_bytes(id.clone(), result.clone(), cx)
                        });
                    }
                    self.thread_view
                        .update(cx, |view, cx| view.attachment_bytes(id, result, cx));
                    return;
                }
            }
            Event::TurnItem(thread, item) => {
                let view = self.view_of(&thread, cx);
                view.update(cx, |view, cx| view.fetched(&thread, *item, cx));
                return;
            }
            Event::GitStatus {
                request,
                cwd,
                local_only,
                result,
            } => self.receive_git_status(cwd, request, local_only, result, cx),
            Event::GitProgress(step) => self.git_progress(step, cx),
            Event::GitActionEnded { action_id, error } => {
                self.git_action_ended(&action_id, error, cx)
            }
            Event::CheckedOut(result) => self.checked_out(result, cx),
            Event::Launched(thread) if self.moving_from.is_some() => {
                // The work goes on in the new thread, so the old one is done.
                if let (Some((source, _)), Some(backend)) =
                    (self.moving_from.take(), self.backend())
                {
                    backend.dispatch(sidebar_command::settle_thread(source));
                }
                self.launched = Some(thread);
                self.open_launched(cx);
            }
            Event::Launched(thread) => {
                self.launched = Some(thread);
                self.open_launched(cx);
            }
            Event::CommandTaken(command, sequence) => {
                self.command_taken(&command, sequence, cx);
                return;
            }
            // Taken in above, whichever server sent them.
            Event::Status(_)
            | Event::Shell(_)
            | Event::Config(_)
            | Event::Providers(_)
            | Event::LimitsRefreshed(_)
            | Event::Settings(_)
            | Event::ScheduledTasks(_)
            | Event::ScheduledTasksUnavailable
            | Event::Workflows(_)
            | Event::Coordination(_)
            | Event::ProviderAuth(..)
            | Event::ProviderInstall(..)
            | Event::Entries { .. }
            | Event::SendFailed(..)
            | Event::CommandFailed(..) => {
                return;
            }
        }
        cx.notify();
    }

    fn rejected_cleanup_failed(
        &mut self,
        from: &ServerKey,
        name: &str,
        error: &std::io::Error,
        cx: &mut Context<Self>,
    ) {
        if self.servers.contains(from) {
            // The user already paired again while cleanup was pending.
            return;
        }
        let t = servers_text(cx);
        let failure = (t.session_remove_failed)(&error.to_string());
        if self.servers.is_empty() && self.connect_form.error.as_deref() == Some(t.session_rejected)
        {
            self.connect_form.error = Some(format!("{} {failure}", t.session_rejected).into());
        } else {
            // Keep any error a newer pairing put on the connect form.
            let rejected = (t.server_session_rejected)(name);
            self.notice = Some(format!("{rejected} {failure}").into());
        }
        cx.notify();
    }
}
