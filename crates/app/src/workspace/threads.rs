//! Actions on threads: starting, opening, moving, and the device a thread has open.

use tern_git::branches;

use tern_connections_view::folder_browser;

use tern_protocol::command::LaunchThread;
use tern_sidebar::awaited::Leaving;

use super::*;

impl Workspace {
    /// Asks for a folder and adds it as a project: in macOS's picker for a
    /// server on this Mac, or from the server's own folders otherwise.
    pub(super) fn pick_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if self.folder_picker() == folders::Picker::Server {
            if let Some(backend) = self.backend().cloned() {
                folder_browser::open(backend, window, cx);
            }
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t(cx).add_project_prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let added = paths
                    .first()
                    .and_then(|folder| project::add(folder))
                    .zip(this.backend());
                if let Some((mutation, backend)) = added {
                    backend.mutate_project(mutation);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the thread `step` places from the selected one in the sidebar.
    pub(super) fn step_thread(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(thread) = self.listing(cx).step(self.selected.as_ref(), step) {
            self.select(Some(thread), cx);
        }
    }

    /// Asks the server for a title that fits `thread`'s conversation.
    pub(super) fn regenerate_title(
        &mut self,
        thread: ThreadId,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = active_backend(&self.servers) else {
            return;
        };
        let busy = self
            .shell()
            .threads
            .iter()
            .any(|row| row.id == thread && row.title_regeneration.is_some());
        if busy || self.regenerating.iter().any(|asked| asked.thread == thread) {
            return;
        }
        self.error = None;
        self.notice = None;
        let (request, command) = title::regenerate(thread);
        self.state
            .apply(Input::CommandSent(Box::new(command.clone()), origin));
        backend.dispatch(command);
        self.regenerating.push(request);
        cx.notify();
    }

    /// Takes in that the server on screen took `command`, as the shell's
    /// change with `sequence`. [`Self::command_refused`] takes in that it did
    /// not.
    pub(super) fn command_taken(
        &mut self,
        command: &CommandId,
        sequence: u64,
        cx: &mut Context<Self>,
    ) {
        let mut asked = self.regenerating.iter_mut();
        if let Some(asked) = asked.find(|asked| &asked.id == command) {
            asked.taken_at = Some(sequence);
            // The rows may have come this far before the answer did.
            self.settle_regenerations();
            cx.notify();
        }
        let awaited = self.state.awaited();
        let deleted = awaited.deleted_by(command).cloned();
        let leaving = awaited.leaving_with(command).cloned();
        self.state.apply(Input::CommandAnswered {
            command: command.clone(),
            taken: true,
        });
        if let Some(deleted) = deleted
            && self.side_chats.parent_of(&deleted).is_some()
        {
            self.side_chats.deleted(&deleted);
            self.sync_side_chats(cx);
            cx.notify();
        }
        if let Some(leaving) = leaving {
            self.open_after(&leaving, cx);
        }
    }

    /// Opens the thread after the one on screen, which the server settled, or
    /// a new thread in its project when no other is open.
    fn open_after(&mut self, settled: &Leaving, cx: &mut Context<Self>) {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value();
        let view = tern_sidebar::View {
            origin: self.servers.active_key().map_or("", ServerKey::origin),
            settings: &prefs.sidebar,
            query: &query,
            shelves: tern_sidebar::rows::shelves_shown(self.shelves, &query),
            collapsed: &prefs.collapsed_groups,
            now: Timestamp::now(),
        };
        match settled.next(self.shell(), &view) {
            Some(next) => self.select(Some(next), cx),
            None => self.new_thread(settled.project().clone(), cx),
        }
    }

    /// Tells how the title generations that ended went.
    pub(super) fn settle_regenerations(&mut self) {
        // The rows, apart from the rest of the workspace this changes.
        let shell = active_shell(&self.servers);
        let mut ended = Vec::new();
        self.regenerating
            .retain(|request| match title::outcome(shell, request) {
                Some(outcome) => {
                    ended.push(outcome);
                    false
                }
                None => true,
            });
        let t = tern_sidebar_view::text::text(self.state.locale());
        for outcome in ended {
            match outcome {
                Outcome::Renamed | Outcome::Dropped => {}
                Outcome::Kept => self.notice = Some(t.title_kept.into()),
                Outcome::Failed(reason) => {
                    self.error = Some((t.title_failed)(reason.as_deref()).into())
                }
            }
        }
    }

    /// Opens the thread at `index` of the sidebar's list.
    pub(super) fn jump_to_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        // While the model picker is open, the same keys pick its models, as
        // upstream binds them only while it is closed. A shortcut with no
        // context outranks the picker's own in GPUI, so it hands them over.
        if self.model_picker.read(cx).is_open() {
            self.picker_jump(index + 1, cx);
            return;
        }
        if self.step_agent_jump(index + 1, cx) {
            return;
        }
        let thread = self.listing(cx).threads().nth(index).cloned();
        if thread.is_some() {
            self.select(thread, cx);
        }
    }

    /// Settles the thread on screen, or unsettles it when it is settled.
    pub(super) fn toggle_settle(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let id = thread.id.clone();
        if is_settled(thread) {
            self.error = None;
            self.send(
                sidebar_command::unsettle_thread(id),
                Origin::Conversation,
                cx,
            );
        } else {
            self.settle_all(vec![id], Origin::Conversation, cx);
        }
    }

    /// Settles `threads`. When the thread on screen is one of them, the next
    /// one takes its place once the server settled it
    /// ([`Self::command_taken`]). One that the server refuses to settle stays,
    /// and the window says why where the user acted, at `origin`.
    pub(super) fn settle_all(
        &mut self,
        threads: Vec<ThreadId>,
        origin: Origin,
        cx: &mut Context<Self>,
    ) {
        if self.backend().is_none() {
            return;
        }
        self.error = None;
        let settles: Vec<(CommandId, ThreadId)> = threads
            .into_iter()
            .filter_map(|thread| {
                let settle = sidebar_command::settle_thread(thread.clone());
                let command = self.send(settle, origin, cx)?;
                Some((command, thread))
            })
            .collect();
        let leaving = self
            .selected_thread()
            .and_then(|open| Leaving::new(open, settles));
        if let Some(leaving) = leaving {
            self.state.apply(Input::SettlingOpen(Box::new(leaving)));
        }
        cx.notify();
    }

    /// Opens a new thread in the project on screen: the new thread's, the
    /// selected thread's, or else the first. A server without projects may
    /// start one without.
    pub(super) fn new_thread_here(&mut self, cx: &mut Context<Self>) {
        let project = self
            .draft
            .clone()
            .or_else(|| {
                self.selected_thread()
                    .map(|thread| thread.project_id.clone())
            })
            .or_else(|| self.first_project().map(|project| project.id.clone()));
        if let Some(project) = project {
            self.new_thread(project, cx);
        } else if self.offers_no_project() {
            self.new_thread_without_project(false, cx);
        }
    }

    /// Shows an empty thread in `project` that its first message starts.
    pub(super) fn new_thread(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.open_draft(project, false, cx);
    }

    /// Shows an empty thread in `project`. When it `carries`, it takes the
    /// place of the new thread on screen, with what was typed and chosen for
    /// that one.
    pub(super) fn open_draft(&mut self, project: ProjectId, carries: bool, cx: &mut Context<Self>) {
        let mut projects = self.shell().projects.iter();
        let Some((title, without_project)) = projects
            .find(|candidate| candidate.id == project)
            .map(|project| (project.title.clone(), self.is_no_project_here(project)))
        else {
            return;
        };
        let carried = if carries {
            self.thread_view.update(cx, |view, cx| view.take_draft(cx))
        } else {
            None
        };
        self.select(None, cx);
        self.leave_page();
        self.draft = Some(project);
        self.show_own_panel(cx);
        // A draft has no terminals of its own.
        self.sync_panel_terminals();
        if !carries {
            self.draft_overrides = new_thread::Overrides::default();
        }
        self.git.reset();
        self.apply_draft_workspace_default();
        self.list_draft_refs(cx);
        self.sync_project_search(cx);
        self.sync_files_tabs(cx);
        self.thread_view.update(cx, |view, cx| {
            let project = (!without_project).then(|| title.into());
            view.start_draft(project, carried, cx)
        });
        cx.notify();
    }

    /// Starts a thread from the draft on screen with its first message,
    /// under the ids the thread view showed the message with.
    pub(super) fn start_thread(
        &mut self,
        text: &str,
        images: Vec<Outgoing>,
        thread: ThreadId,
        message: MessageId,
        cx: &mut Context<Self>,
    ) {
        match self.new_thread_launch(text, !images.is_empty(), thread, message.clone(), cx) {
            // The launch needs a server, so there is a backend.
            Ok(launch) => {
                if let Some(backend) = self.backend() {
                    send_launch(backend, launch, images)
                }
            }
            Err(reason) => self.thread_view.update(cx, |view, cx| {
                view.send_failed(&message, reason, cx);
            }),
        }
    }

    /// The new thread the draft on screen starts with `text`, as `thread`
    /// with its first message `message`, or why it cannot start.
    pub(super) fn new_thread_launch(
        &self,
        text: &str,
        has_images: bool,
        thread: ThreadId,
        message: MessageId,
        cx: &App,
    ) -> Result<LaunchThread, String> {
        let (Some(project), Some(_)) = (self.draft.clone(), self.backend()) else {
            return Err(t(cx).not_connected.into());
        };
        let Some(workspace) = branches::strategy(self.git.draft.choice(), self.git.draft.refs())
        else {
            return Err(tern_git_view::text::t(cx).no_base_branch.into());
        };
        let settings = self.draft_settings(&project, &self.draft_overrides);
        if let Some((model, runtime, _)) = &settings
            && !new_thread::permits_launch(model, runtime, self.providers())
        {
            return Err(crate::settings_page::new_thread_defaults::text(cx)
                .unsupported_launch_permissions
                .into());
        }
        let mut launch = settings
            .and_then(|settings| new_thread::launch(project, settings, workspace, text, has_images))
            .ok_or_else(|| t(cx).no_model_to_start_with.to_owned())?;
        launch.thread_id = thread;
        launch.initial_message.message_id = message;
        Ok(launch)
    }

    /// Forks `thread` at the end of `run` and opens the new thread once the
    /// shell lists it.
    pub(super) fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        let title = self
            .shell()
            .threads
            .iter()
            .find(|row| row.id == thread)
            .map(|row| workflows::shown_title(row, cx))
            .unwrap_or_default();
        let (target, fork) = tern_conversation::command::fork_thread(thread, run, &title);
        backend.dispatch(fork);
        self.launched = Some(target);
        self.open_launched(cx);
    }

    /// Opens the thread the server started, once the shell lists it.
    pub(super) fn open_launched(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.launched else {
            return;
        };
        if self.shell().threads.iter().any(|row| &row.id == thread) {
            let thread = self.launched.take();
            self.select(thread, cx);
        }
    }

    /// Pins the thread on screen, or unpins it.
    pub(super) fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let id = thread.id.clone();
        let command = if thread.pinned_at.is_some() {
            sidebar_command::unpin_thread(id)
        } else {
            sidebar_command::pin_thread(id, pin_order::top_key(self.shell()))
        };
        self.send(command, Origin::Conversation, cx);
    }

    /// Sends `command` for the sidebar while there is a server to take it.
    pub(super) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.backend().is_some() {
            // The error shown is about an earlier command.
            self.error = None;
            self.send(command, Origin::Sidebar, cx);
            cx.notify();
        }
    }

    /// Sends `command` for what the user did at `origin`, noting it first for
    /// undo. While an action on a thread
    /// waits for its answer, the same one again is not sent. Returns the id of
    /// the command whose answer says how it went, or `None` without a server.
    pub(super) fn send(
        &mut self,
        command: Command,
        origin: Origin,
        cx: &mut Context<Self>,
    ) -> Option<CommandId> {
        let backend = active_backend(&self.servers)?;
        if let Some(waiting) = self.state.awaited().repeated(&command) {
            return Some(waiting.clone());
        }
        let joined = self.undos.record(
            &command,
            active_shell(&self.servers),
            self.selected.as_ref(),
            cx.background_executor().now(),
        );
        let id = command.id().clone();
        self.state
            .apply(Input::CommandSent(Box::new(command.clone()), origin));
        backend.dispatch(command);
        if joined {
            self.time_undo_notice(cx);
        }
        cx.notify();
        Some(id)
    }

    /// Takes in that the server refused `command`, which the notice may say
    /// was done.
    pub(super) fn undo_refused(&mut self, command: &CommandId, cx: &mut Context<Self>) {
        if self.undos.refused(command) {
            self.time_undo_notice(cx);
            cx.notify();
        }
    }

    /// Ends the undo notice once its time is over.
    fn time_undo_notice(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        // With no action in it nothing shows, and the time under way ends what
        // a refusal could still bring back.
        let Some(left) = self.undos.time_left(now) else {
            return;
        };
        if left.is_zero() {
            // It was over before what is refused now took its place.
            self.undos.clear();
            self._undo_expiry = None;
            return;
        }
        self._undo_expiry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(left).await;
            let _ = this.update(cx, |this, cx| {
                this.undos.clear();
                cx.notify();
            });
        }));
    }

    /// Undoes the latest thread actions the notice names.
    pub(super) fn undo_thread_action(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = active_backend(&self.servers) else {
            return;
        };
        let Some(undo) = self
            .undos
            .take(active_shell(&self.servers), Timestamp::now())
        else {
            return;
        };
        self.error = None;
        for command in undo.commands {
            let sent = Input::CommandSent(Box::new(command.clone()), Origin::Sidebar);
            self.state.apply(sent);
            backend.dispatch(command);
        }
        if undo.reopen.is_some() {
            // It opens once the shell lists it again.
            self.launched = undo.reopen;
            self.open_launched(cx);
        }
        cx.notify();
    }

    /// Opens a picker of the thread or new thread on screen, or closes it
    /// when it is open.
    pub(super) fn toggle_picker(
        &mut self,
        picker: Picker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if picker == Picker::Model {
            let open = !self.model_picker.read(cx).is_open();
            self.set_model_picker_open(open, window, cx);
            return;
        }
        if self.open_picker == Some(picker) {
            // Focus is in its menu, which Escape closes.
            window.dispatch_action(Box::new(Cancel), cx);
            return;
        }
        let target = match (self.draft.clone(), self.selected.clone()) {
            (Some(project), _) => Target::Draft(project),
            (None, Some(thread)) => Target::Thread(thread),
            (None, None) => return,
        };
        let enabled = match picker {
            Picker::Model => !self.models.is_empty(),
            Picker::Mode => self.current_settings(&target).is_some(),
            Picker::Workspace => self.draft_offers_git(),
        };
        if !enabled {
            return;
        }
        let trigger = match picker {
            Picker::Model => return,
            Picker::Mode => &self.mode_picker_focus,
            Picker::Workspace => &self.git.workspace_focus,
        };
        // The picker's popover opens on Confirm from its trigger, as on Enter.
        self.focus_before_picker = window.focused(cx);
        trigger.focus(window, cx);
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
    }

    /// Moves pinned `thread` one place up or down the pinned list.
    pub(super) fn move_pin(&mut self, thread: &ThreadId, up: bool, cx: &mut Context<Self>) {
        self.error = None;
        for (id, key) in pin_order::move_in(self.shell(), thread, up, Timestamp::now()) {
            self.send(sidebar_command::reorder_pin(id, key), Origin::Sidebar, cx);
        }
        cx.notify();
    }

    /// Moves `thread` to `project` by a new thread there that reads it.
    pub(super) fn move_thread(
        &mut self,
        thread: ThreadId,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = active_backend(&self.servers) else {
            return;
        };
        self.error = None;
        match relocate::move_thread(self.shell(), &thread, &project, self.environment()) {
            Some(launch) => {
                let first = launch.initial_message.message_id.clone();
                self.moving_from = Some((thread, first));
                backend.launch(launch, Vec::new());
            }
            None => {
                self.error = Some(t(cx).no_machine_to_reference.into());
            }
        }
        cx.notify();
    }
}

/// Starts `launch` on `backend`'s server, with the files its first message
/// carries.
pub(super) fn send_launch(backend: &Backend, launch: LaunchThread, images: Vec<Outgoing>) {
    backend.launch(launch, images)
}

#[cfg(test)]
mod tests;
