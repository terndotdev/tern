//! Where the window goes on the server on screen, and what of it follows. Where
//! it is, the state knows.

use tern_sidebar::visits::Visit;

use super::*;

impl Workspace {
    /// Opens a thread of any server, making its server the active one.
    pub(super) fn select_on(&mut self, thread: ServerThread, cx: &mut Context<Self>) {
        let ServerThread { server, id } = thread;
        self.switch_server(server, move |this, cx| this.select(Some(id), cx), cx);
    }

    /// Opens `thread`, or closes the one on screen.
    pub(super) fn select(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if thread.is_some() {
            // A thread picked in the sidebar takes the page's place, also the one
            // that is under it.
            self.leave_page();
        }
        self.take(Input::Select(thread), cx);
    }

    /// Opens `thread` in the main view under its `title`, where the thread
    /// lists may leave it out. It then goes with `parent`, which they have.
    pub(super) fn select_unlisted(
        &mut self,
        thread: ThreadId,
        title: SharedString,
        parent: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.leave_page();
        let title = title.into();
        self.take(Input::SelectUnlisted { thread, title }, cx);
        if self.selected_thread().is_none() {
            self.panel.opened_from = parent;
        }
    }

    /// Has the rest of the window follow to where the state went
    /// ([`Effect::Moved`](crate::state::Effect)). Each part has a line of its own,
    /// which goes once the part follows from the state by itself. They are in
    /// order: the panel is the new thread's before what its tabs show is looked at.
    pub(super) fn follow_selection(&mut self, cx: &mut Context<Self>) {
        self.show_own_panel(cx);
        self.subagents_fold = Default::default();
        self.visits = VisitTracker::default();
        self._pending_visit = None;
        self.open_conversation(cx);
        self.track_visit(cx);
        self.sync_side_chats(cx);
        self.leave_thread(cx);
        self.follow_devices(cx);
        self.sync_rewind(cx);
        self.sync_shell_thread(cx);
        self.sync_pull_request(cx);
        self.sync_docker(cx);
        self.sync_project_search(cx);
        self.sync_files_tabs(cx);
        self.sync_stashes(cx);
        self.sync_git();
        self.sync_panel_terminals();
    }

    /// Has the main view show the selected thread, and the server send it.
    fn open_conversation(&mut self, cx: &mut Context<Self>) {
        let (thread, folder) = (self.state.selected().cloned(), self.thread_folder());
        self.thread_view.update(cx, |view, cx| {
            view.open(thread.clone(), cx);
            view.set_folder(folder, cx);
        });
        if let Some(backend) = self.backend() {
            backend.open_thread(thread);
        }
    }

    /// Records on the server that the user sees the selected thread, as its
    /// row changes.
    pub(super) fn track_visit(&mut self, cx: &mut Context<Self>) {
        // A background shell update or a timer behind a page isn't a visit.
        if !self.state.window_active() || !self.shows_conversation() {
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
}
