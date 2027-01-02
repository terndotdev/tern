//! Actions on threads: starting, opening, moving, and the device a thread has open.

use tern_connections_view::folder_browser;

use super::*;

impl Workspace {
    /// Asks for a folder and adds it as a project: in macOS's picker for a
    /// server on this Mac, or from the server's own folders otherwise.
    pub(super) fn pick_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_failure(cx);
        if self.folder_picker() == folders::Picker::Server {
            let server = self.servers().active_key().cloned();
            if let Some(key) = server
                && let Some(server) = self.folders_of(&key, cx)
            {
                let add = self.sending(
                    move |folder_browser::Add(folder)| (key.clone(), folder),
                    |this, (server, folder), _, cx| {
                        this.add_project_in(server, std::path::Path::new(&folder), cx)
                    },
                    cx,
                );
                folder_browser::open(server, add, window, cx);
            }
            return;
        }
        // The user can work on another server by the time they have picked one.
        let server = self.servers().active_key().cloned();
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
                if let Some((server, folder)) = server.zip(paths.first()) {
                    this.add_project_in(server, folder, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the thread `step` places from the selected one in the sidebar.
    pub(super) fn step_thread(&mut self, step: isize, cx: &mut Context<Self>) {
        let time = Timestamp::now();
        self.change_sidebar(SidebarChange::Step { by: step, time }, cx);
    }

    /// Opens the thread at `index` of the sidebar's list.
    pub(super) fn jump_to_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        // While the model picker is open, the same keys pick its models, as
        // upstream binds them only while it is closed. A shortcut with no
        // context outranks the picker's own in GPUI, so it hands them over.
        if self.stage.pickers.model.read(cx).is_open() {
            self.picker_jump(index + 1, cx);
            return;
        }
        if self.step_agent_jump(index + 1, cx) {
            return;
        }
        let time = Timestamp::now();
        self.change_sidebar(SidebarChange::Jump { to: index, time }, cx);
    }

    /// Asks this of the thread that was drawn last.
    pub(super) fn ask_of_shown(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.take(Input::At(self.place, ask), cx);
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

    /// The server at `key` as a dialog that lists its folders has it.
    pub(super) fn folders_of(
        &self,
        key: &ServerKey,
        cx: &Context<Self>,
    ) -> Option<folder_browser::Server> {
        let backend = self.run(key)?.backend.clone();
        #[expect(
            clippy::disallowed_methods,
            reason = "the dialog reads the window outside every update"
        )]
        let workspace = cx.weak_entity();
        let key = key.clone();
        let is_followed = move |cx: &App| {
            let workspace = workspace.upgrade();
            workspace.is_some_and(|this| this.read(cx).servers().contains(&key))
        };
        Some(folder_browser::Server {
            backend,
            is_followed: std::rc::Rc::new(is_followed),
        })
    }

    /// Adds the project in `folder` to `server`, where the user asked for it.
    pub(super) fn add_project_in(
        &mut self,
        server: ServerKey,
        folder: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        if let Some(change) = project::add(folder).map(Box::new) {
            self.take(Input::ChangeProject { server, change }, cx);
        }
    }

    /// Shows an empty thread in `project` that its first message starts.
    pub(super) fn new_thread(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let carries = false;
        self.take(Input::Draft { project, carries }, cx);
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

    /// Sends `command` for the sidebar while there is a server to take it.
    pub(super) fn dispatch(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.backend().is_some() {
            // The error shown is about an earlier command.
            self.forget_failure(cx);
            self.send(command, Origin::Sidebar, cx);
            cx.notify();
        }
    }

    /// Sends `command` to `server`, which the user asked for in the sidebar while that was on
    /// screen.
    pub(super) fn send_to(&mut self, server: ServerKey, command: Command, cx: &mut Context<Self>) {
        let command = Box::new(command);
        self.take(Input::SendTo { server, command }, cx);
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
            let open = !self.stage.pickers.model.read(cx).is_open();
            self.set_model_picker_open(open, window, cx);
            return;
        }
        if self.state.open_picker() == Some(picker) {
            // Focus is in its menu, which Escape closes.
            window.dispatch_action(Box::new(Cancel), cx);
            return;
        }
        let trigger = match picker {
            Picker::Model => return,
            Picker::Mode => {
                let controls = self.state.controls(Pane::Main);
                if controls.is_none_or(|controls| controls.model.runtime.is_none()) {
                    return;
                }
                &self.stage.pickers.mode_focus
            }
            Picker::Workspace if !self.draft_offers_git(cx) => return,
            Picker::Workspace => self.stage.pickers.branches.read(cx).workspace_focus(),
        };
        // The picker's popover opens on Confirm from its trigger, as on Enter.
        let trigger = trigger.clone();
        self.stage.pickers.focus_before = window.focused(cx);
        trigger.focus(window, cx);
        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
    }

    /// Moves pinned `thread` one place up or down the pinned list.
    pub(super) fn move_pin(&mut self, thread: &ServerThread, up: bool, cx: &mut Context<Self>) {
        let ServerThread { server, id } = thread;
        let Some(followed) = self.servers().get(server) else {
            return self.say_server_gone(cx);
        };
        let moves = pin_order::move_in(followed.shell(), id, up, Timestamp::now());
        self.forget_failure(cx);
        for (id, key) in moves {
            self.send_to(server.clone(), sidebar_command::reorder_pin(id, key), cx);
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
        // Both were there as the menu opened, which can be a while ago.
        let shell = self.shell();
        if !shell.threads.iter().any(|row| row.id == thread) {
            return self.fail(conversation_text(cx).thread_link_not_found, cx);
        }
        if !shell.projects.iter().any(|row| row.id == project) {
            return self.fail(tern_listings_view::text::t(cx).project_gone, cx);
        }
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

#[cfg(test)]
mod tests;
