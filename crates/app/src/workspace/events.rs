//! What the backend reports, applied to the workspace.

use std::time::Instant;

use super::*;
use crate::state::Effect;
use crate::state::LeftOfEvent;
use crate::state::Reply;
use tern_devices::server::DeviceEvent;
#[cfg(target_os = "macos")]
use tern_devices::server::MacAppEvent;
use tern_preview::discovery::PreviewEvent;
use tern_protocol::preview_automation::RequestItem;
use tern_protocol::thread::{ThreadChange, ThreadStreamItem};
use tern_terminal::server::TerminalEvent;

use super::queue::After;
use super::route::{Left, route};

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
    PreviewRequest {
        item: RequestItem,
        /// When that was, as an agent waits only so long. The window may be busy for longer
        /// before it takes this in, as while a dialog of the system is open.
        came: Instant,
    },
}

/// One server's channel. It ends once every source has gone.
pub(super) type Channel = (
    tokio::sync::mpsc::UnboundedSender<Incoming>,
    tokio::sync::mpsc::UnboundedReceiver<Incoming>,
);

impl Workspace {
    /// Applies what came over the channel of `server`: the state takes its part
    /// first, then the old code what is left, and what the state's part leads to
    /// comes last.
    pub(super) fn take_in(&mut self, server: ServerId, incoming: Incoming, cx: &mut Context<Self>) {
        let Some(from) = self.state.key_of(server).cloned() else {
            // A server removed or paired again meanwhile.
            return;
        };
        let on_screen = self.servers().is_active(&from);
        let (input, left) = route(server, incoming, on_screen);
        let After {
            mut effects,
            refused,
            changed,
            moved,
            reply,
        } = match input {
            Some(input) => {
                cx.notify();
                self.apply(input, cx)
            }
            None => After::nothing(),
        };
        match left {
            Left::Server(left) => match left {
                LeftOfEvent::Event(event) => {
                    self.receive_backend(&from, *event, refused, changed, cx)
                }
                LeftOfEvent::Shell { of_projects } => {
                    let effects = std::mem::take(&mut effects);
                    self.shell_came(&from, of_projects, changed, moved, effects, cx);
                }
                LeftOfEvent::Config => self.config_came(&from, cx),
                LeftOfEvent::Nothing => {}
                LeftOfEvent::Attachment { id, bytes } => {
                    if on_screen {
                        let opening = match reply {
                            Some(Reply::Opening(opening)) => Some(opening),
                            _ => None,
                        };
                        self.attachment_came(id, bytes, opening, cx);
                    }
                }
                LeftOfEvent::File { file, result } => {
                    // Without one the window left the server since, and whoever asked with it. Then
                    // that it could not be read is of no use to the user either.
                    if let Some(Reply::ReadFor(owner)) = reply {
                        self.file_came(&from, owner, file, result, cx);
                    }
                }
                LeftOfEvent::Found(result) => {
                    if let Some(Reply::FoundFor { slot, ticket }) = reply {
                        self.contents_found(slot, ticket, result, cx);
                    }
                }
            },
            // A terminal keeps running while its server or thread is not on screen.
            Left::TerminalStream {
                thread,
                terminal,
                event,
                read,
            } => {
                self.receive_terminal(&from, thread, terminal, event, cx);
                // The screen has the output now; the backend may read on.
                drop(read);
            }
            Left::TerminalFolderMissing {
                thread,
                terminal,
                folder,
                message,
            } => self.terminal_folder_missing(&from, thread, terminal, &folder, message, cx),
            Left::Devices => self.devices_came(&from, on_screen, cx),
            Left::Device(event) => self.receive_device(on_screen, event, cx),
            #[cfg(target_os = "macos")]
            Left::MacApp(event) => self.receive_mac_app(&from, event, cx),
            Left::Preview(event) => self.receive_preview(&from, event, cx),
            Left::PreviewRequest { request, came } => {
                self.receive_preview_request(server, request, came, cx);
            }
        }
        for effect in effects {
            self.carry_out(effect, cx);
        }
    }

    /// Applies what the server at `from` reported, or what comes to the same.
    pub(super) fn receive(&mut self, from: &ServerKey, event: Event, cx: &mut Context<Self>) {
        let server = self.servers().get(from).map(state::Server::id);
        if let Some(server) = server {
            self.take_in(server, Incoming::Backend(Box::new(event)), cx);
        }
    }

    /// Applies what the state left of `event`, from the server at `from`. Only
    /// the active server's news reaches the conversation and the panels; the
    /// others keep their rows and connection for the sidebar. `refused` is
    /// where the user did what the server refused, if the state knew.
    /// `link_changed` says whether the server became reachable or no longer is.
    fn receive_backend(
        &mut self,
        from: &ServerKey,
        event: Event,
        refused: Option<Origin>,
        link_changed: bool,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers().is_active(from);
        let Some(server) = self.state.servers().get(from) else {
            // A server removed meanwhile.
            return;
        };
        let event = match event {
            Event::Status(ConnectionStatus::Unauthorized) => {
                // The token will not work again: the server has to be paired anew.
                let local = from.origin() == tern_connections_view::local::local_origin(cx);
                let token = (!local).then(|| server.token().to_owned());
                let name = self.state.server_name(from).unwrap_or_default();
                self.drop_server(from, cx);
                let t = servers_text(cx);
                if self.servers().is_empty() {
                    let rejected = Step::Say(Some(t.session_rejected.into()));
                    self.take(Input::ConnectForm(rejected), cx);
                } else {
                    self.say((t.server_session_rejected)(&name), cx);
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
                if !connected {
                    alerts::dismiss(&[DismissToasts::Server(from.0.clone())], cx);
                }
                // The Usage page shows how each server's connection stands.
                let unencrypted = status == ConnectionStatus::Unencrypted;
                let usage_changed =
                    link_changed || unencrypted || status == ConnectionStatus::Unauthorized;
                if active
                    && link_changed
                    && let Some(listing) = self.stage.pages.listing()
                {
                    listing.refresh(cx);
                }
                // The Usage page reads every server it sums, not only the
                // active one.
                if usage_changed {
                    self.refresh_usage(from, cx);
                }
                if unencrypted {
                    // It stays in the list, and the notice says why it will
                    // not connect: tern does not try again on its own.
                    let name = self.state.server_name(from).unwrap_or_default();
                    let error = (servers_text(cx).server_unencrypted)(&name);
                    self.connection_error(error, cx);
                }
                cx.notify();
                return;
            }
            Event::Settings(settings) => {
                if active {
                    self.show_settings(settings, cx);
                    cx.notify();
                }
                // A provider's usage access is a setting, on any server the
                // Usage page sums.
                self.refresh_usage(from, cx);
                return;
            }
            // The file picker asked the server it opened for.
            Event::Entries { cwd, query, result } => {
                let files = self.stage.modals.files.as_ref();
                let files = files.filter(|files| files.server == *from);
                if let Some(picker) = files.and_then(|files| files.picker.upgrade()) {
                    let (cwd, query, result) = (cwd.clone(), query.clone(), result.clone());
                    picker.update(cx, |picker, cx| picker.receive(cwd, query, result, cx));
                }
                // The composer's `@` menu asked for the folder on screen.
                if active && self.composer_folder().as_ref() == Some(&cwd) {
                    if self
                        .stage
                        .conversations
                        .beside
                        .read(cx)
                        .open_thread()
                        .is_some()
                    {
                        let (query, result) = (query.clone(), result.clone());
                        self.composer(Pane::Beside, cx)
                            .update(cx, |composer, cx| composer.take_files(query, result, cx));
                    }
                    self.composer(Pane::Main, cx)
                        .update(cx, |composer, cx| composer.take_files(query, result, cx));
                }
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
                let lineage_changed = self.state.selected() == Some(&thread)
                    && self.thread_panel_shows()
                    && (matches!(&item, ThreadStreamItem::Snapshot { .. })
                        || matches!(&item, ThreadStreamItem::Event { event, .. }
                            if matches!(&event.change, ThreadChange::Subagent(_))));
                let Some(view) = self.view_of(&thread) else {
                    return;
                };
                let told = view.update(cx, |view, cx| view.apply(&thread, item, cx));
                if let Some(told) = told {
                    self.hear(told, cx);
                }
                if lineage_changed {
                    cx.notify();
                }
                return;
            }
            Event::ThreadClosed(thread, reason) => {
                if let Some(view) = self.view_of(&thread) {
                    view.update(cx, |view, cx| view.close(&thread, reason, cx));
                }
                return;
            }
            Event::ResetCreditUsed(result) => self.reset_credit_used(result, cx),
            Event::MediaBytes(path, result) => {
                self.media_bytes(path, result, cx);
                return;
            }
            Event::MediaUrl(path, result) => self.media_url(path, result, cx),
            Event::CommandOutput(thread, item, frame) => {
                if let Some(view) = self.view_of(&thread) {
                    view.update(cx, |view, cx| {
                        view.command_output(&thread, item, &frame, cx)
                    });
                }
                return;
            }
            Event::TurnDiff {
                thread,
                range,
                result,
            } => {
                // Each takes only what it asked for, on screen or not.
                let views = self.all_views();
                for (panel, _) in views.filter_map(|views| views.changes.as_ref()) {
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
                if let Some(view) = self.view_of(&thread)
                    && let Some(told) =
                        view.update(cx, |view, cx| view.older_page(&thread, &cursor, result, cx))
                {
                    self.hear(told, cx);
                }
                return;
            }
            Event::TurnItem(thread, item) => {
                if let Some(view) = self.view_of(&thread) {
                    view.update(cx, |view, cx| view.fetched(&thread, *item, cx));
                }
                return;
            }
            // Moved into the state, which leaves something else of them.
            Event::Shell(_)
            | Event::Config(_)
            | Event::Providers(_)
            | Event::ProvidersRefreshed(_)
            | Event::Launched(_)
            | Event::AttachmentBytes(..)
            | Event::FileRead { .. }
            | Event::ContentsFound { .. }
            | Event::CommandTaken(..)
            | Event::PromptSuggestion(..)
            | Event::SearchResults(..)
            | Event::ProviderAuth(..)
            | Event::ProviderInstall(..)
            | Event::GitStatus { .. }
            | Event::GitProgress(_)
            | Event::GitActionEnded { .. }
            | Event::CheckedOut(_)
            | Event::LimitsRefreshed(_)
            | Event::ScheduledTasks(_)
            | Event::ScheduledTasksUnavailable
            | Event::Workflows(_)
            | Event::Coordination(_) => return,
            // Taken in above, whichever server sent them.
            Event::Status(_)
            | Event::Settings(_)
            | Event::Entries { .. }
            | Event::SendFailed(..)
            | Event::CommandFailed(..) => {
                return;
            }
        }
        cx.notify();
    }

    /// What follows once the state has a change of a server's rows. `changed` says
    /// whether one is another now, `moved` which projects have another folder, and
    /// `effects` what the state decided by them. Where the window went by them it is
    /// already.
    fn shell_came(
        &mut self,
        from: &ServerKey,
        of_projects: bool,
        changed: bool,
        moved: Vec<ProjectMoved>,
        effects: Vec<Effect>,
        cx: &mut Context<Self>,
    ) {
        let active = self.servers().is_active(from);
        let Some(server) = self.servers().get(from) else {
            return;
        };
        let shell = server.shell();
        if shell.synchronized {
            static SYNCED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            crate::perf::mark_once(&SYNCED, || {
                format!("sidebar filled, {} threads", shell.threads.len())
            });
        }
        let present: Option<std::collections::HashSet<ThreadId>> = (changed && shell.synchronized)
            .then(|| shell.threads.iter().map(|row| row.id.clone()).collect());
        self.follow_project_folders(from, moved, cx);
        // A server off screen has some of these too: it has news, and stops at the same limit.
        let is_early = |effect: &Effect| matches!(effect, Effect::Tell(_) | Effect::Accounts(_));
        let (early, rest): (Vec<_>, Vec<_>) = effects.into_iter().partition(is_early);
        for effect in early {
            self.carry_out(effect, cx);
        }
        if active {
            if changed
                && of_projects
                && let Some(page) = self.stage.pages.settings()
            {
                page.update(cx, SettingsPage::project_thread_defaults_changed);
            }
            for effect in rest {
                self.carry_out(effect, cx);
            }
            // An item of its thread can come next, which is drawn by them.
            self.show_beside(cx);
            self.sync_pull_request(cx);
            self.sync_project_search(cx);
            // Rows that come before the conversation does, as after a connection that was
            // back at once, have the trees read again with it.
            self.sync_files_changes(cx);
        } else {
            // Nothing opens by the rows of a server off screen, but a message to it can come
            // back.
            for effect in rest {
                self.carry_out(effect, cx);
            }
        }
        // Once a gone thread is off the screen.
        if let Some(present) = &present {
            self.drop_gone_panel_sizes(from, present, cx);
        }
    }

    /// What follows once the state has a server's config.
    fn config_came(&mut self, from: &ServerKey, cx: &mut Context<Self>) {
        if self.servers().get(from).is_none() {
            return;
        }
        self.sync_model_options(from);
        self.settle_terminal_lines(from, cx);
        if self.servers().is_active(from) {
            self.apply_config(cx);
        }
    }

    fn rejected_cleanup_failed(
        &mut self,
        from: &ServerKey,
        name: &str,
        error: &std::io::Error,
        cx: &mut Context<Self>,
    ) {
        if self.servers().contains(from) {
            // The user already paired again while cleanup was pending.
            return;
        }
        let t = servers_text(cx);
        let failure = (t.session_remove_failed)(&error.to_string());
        if self.servers().is_empty()
            && self.state.connect_form().error() == Some(t.session_rejected)
        {
            let failure = format!("{} {failure}", t.session_rejected);
            self.take(Input::ConnectForm(Step::Say(Some(failure))), cx);
        } else {
            // Keep any error a newer pairing put on the connect form.
            let rejected = (t.server_session_rejected)(name);
            self.say(format!("{rejected} {failure}"), cx);
        }
        cx.notify();
    }
}
