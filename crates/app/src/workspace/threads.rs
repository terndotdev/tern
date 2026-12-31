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
        self.forget_failure(cx);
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
        if let Some(thread) = self.listing(cx).step(self.state.selected(), step) {
            self.select(Some(thread), cx);
        }
    }

    /// Opens the thread after the one on screen, which the server settled, or
    /// a new thread in its project when no other is open.
    pub(super) fn open_after(&mut self, settled: &Leaving, cx: &mut Context<Self>) {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value();
        let view = tern_sidebar::View {
            origin: self.servers().active_key().map_or("", ServerKey::origin),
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
            self.forget_failure(cx);
            self.send(
                sidebar_command::unsettle_thread(id),
                Origin::Conversation,
                cx,
            );
        } else {
            let (threads, origin) = (vec![id], Origin::Conversation);
            self.take(Input::Settle { threads, origin }, cx);
        }
    }

    /// Opens a new thread in the project on screen: the new thread's, the
    /// selected thread's, or else the first. A server without projects may
    /// start one without.
    pub(super) fn new_thread_here(&mut self, cx: &mut Context<Self>) {
        let project = self
            .state
            .draft()
            .cloned()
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
        self.take(Input::Draft(project), cx);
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
        let (Some(project), Some(_)) = (self.state.draft().cloned(), self.backend()) else {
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
        self.take(Input::Starting(target), cx);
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
            self.forget_failure(cx);
            self.send(command, Origin::Sidebar, cx);
            cx.notify();
        }
    }

    /// Sends `command` for what the user did at `origin`.
    pub(super) fn send(&mut self, command: Command, origin: Origin, cx: &mut Context<Self>) {
        self.take(Input::Send(Box::new(command), origin), cx);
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
        let target = match (self.state.draft().cloned(), self.state.selected().cloned()) {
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
        self.forget_failure(cx);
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
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        self.forget_failure(cx);
        match relocate::move_thread(self.shell(), &thread, &project, self.environment()) {
            Some(launch) => {
                let first = launch.initial_message.message_id.clone();
                let from = thread;
                self.take(Input::Moving { from, first }, cx);
                backend.launch(launch, Vec::new());
            }
            None => {
                self.fail(t(cx).no_machine_to_reference, cx);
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
