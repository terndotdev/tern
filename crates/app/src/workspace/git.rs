//! Where a new thread works and on which branch. The line under the
//! composer that shows it, upstream's branch toolbar, is
//! `tern_git_view::branch_toolbar`, which reaches the choice through its
//! `Host`.

use tern_core::RpcError;
use tern_git::branches::{self, Choice, Pick, Refs};
use tern_git::draft::Draft;
use tern_git_view::branch_toolbar;
use tern_protocol::vcs::VcsRef;

use super::*;
use tern_git_view::text::t;

#[cfg(test)]
mod tests;

/// The new thread's workspace and branch, with the pickers that choose them.
pub(super) struct DraftGit {
    pub(super) draft: Draft,
    refs_read: Option<Task<()>>,
    /// Whether the branch picker is open.
    branch_open: bool,
    /// The branch picker's search field.
    query: Entity<InputState>,
    /// The workspace picker's trigger, which a shortcut opens.
    pub(super) workspace_focus: FocusHandle,
    _query_events: Subscription,
}

impl DraftGit {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let placeholder = t(cx).search_branches;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_events =
            cx.subscribe_in(&query, window, |this, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.pick_first_branch(window, cx),
                _ => {}
            });
        Self {
            draft: Draft::default(),
            refs_read: None,
            branch_open: false,
            query,
            workspace_focus: cx.focus_handle(),
            _query_events: query_events,
        }
    }

    /// Forgets the choice and the branches, for another new thread.
    pub(super) fn reset(&mut self) {
        self.draft = Draft::default();
        self.refs_read = None;
        self.branch_open = false;
    }

    pub(super) fn relocalize(&self, placeholder: &'static str, window: &mut Window, cx: &mut App) {
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
}

impl Workspace {
    /// The folder of the project the new thread starts in. One without a
    /// project has none until it starts: the No project's holds the folders
    /// of the other threads.
    pub(super) fn draft_root(&self) -> Option<String> {
        let draft = self.state.draft()?;
        self.shell()
            .projects
            .iter()
            .find(|project| &project.id == draft)
            .filter(|project| !self.is_no_project_here(project))
            .map(|project| project.workspace_root.clone())
    }

    pub(super) fn apply_draft_workspace_default(&mut self) {
        let Some(draft) = self.state.draft() else {
            return;
        };
        let project = self
            .shell()
            .projects
            .iter()
            .find(|project| &project.id == draft);
        // A thread without a project gets a folder of its own, and has no
        // repository to make a worktree of.
        let mode = if project.is_some_and(|project| self.is_no_project_here(project)) {
            None
        } else {
            tern_composer::new_thread::default_workspace(project, self.server_config())
        };
        self.git.draft.take_default(mode);
    }

    /// Whether the new thread on screen can choose its workspace and branch:
    /// its project is in a repository.
    pub(super) fn draft_offers_git(&self) -> bool {
        self.state.draft().is_some() && (self.git.branch_open || self.git.draft.offers_git())
    }

    /// Asks for the branches of the folder the new thread works in.
    pub(super) fn list_draft_refs(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.draft_refs_folder() else {
            return;
        };
        let answer = self
            .backend()
            .map(|backend| backend.find_refs(folder.clone()));
        self.git.draft.start_read(folder);
        let Some(answer) = answer else {
            self.finish_draft_refs(Err(RpcError::Interrupted.to_string()));
            return;
        };
        // A newer lookup or leaving this draft drops this task, including
        // when the user returns to a folder before its earlier read ends.
        self.git.refs_read = Some(cx.spawn(async move |this, cx| {
            let result = answer
                .await
                .unwrap_or_else(|_| Err(RpcError::Interrupted.to_string()))
                .map(Refs::from);
            let _ = this.update(cx, |this, cx| {
                this.finish_draft_refs(result);
                cx.notify();
            });
        }));
    }

    /// A project update can replace the draft's folder while it is open.
    pub(super) fn sync_draft_refs(&mut self, cx: &mut Context<Self>) {
        let folder = self.draft_refs_folder();
        if folder.as_deref() != self.git.draft.folder() {
            if folder.is_some() {
                self.list_draft_refs(cx);
            } else {
                self.git.draft.forget_refs();
                self.git.refs_read = None;
                self.git.branch_open = false;
            }
        }
    }

    fn draft_refs_folder(&self) -> Option<String> {
        let root = self.draft_root()?;
        Some(branches::checkout_folder(self.git.draft.choice(), &root).to_owned())
    }

    fn finish_draft_refs(&mut self, result: Result<Refs, String>) {
        self.git.draft.finish_read(result);
        self.git.refs_read = None;
        self.apply_draft_workspace_default();
    }

    /// Sets where the new thread works, which lists that folder's branches.
    pub(super) fn set_draft_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.git.draft.choose(choice) {
            self.list_draft_refs(cx);
        }
        cx.notify();
    }

    /// Works in the worktree of the project's latest thread, as upstream's
    /// Command-Shift-L does.
    pub(super) fn use_previous_worktree(&mut self, cx: &mut Context<Self>) {
        if !self.draft_offers_git() {
            return;
        }
        let Some(project) = self.state.draft().cloned() else {
            return;
        };
        let current = self.git.draft.worktree();
        if let Some(previous) = branches::previous_worktree(self.shell(), &project, current) {
            self.set_draft_workspace(previous.choice(), cx);
        }
    }

    /// Opens the branch picker of the new thread, or closes it.
    pub(super) fn toggle_branch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.draft_offers_git() {
            return;
        }
        let open = !self.git.branch_open;
        self.branch_picker_opened(open, window, cx);
    }

    fn branch_picker_opened(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.git.branch_open = open;
        if open {
            self.git
                .query
                .update(cx, |input, cx| input.set_value("", window, cx));
            // Branches made outside tern show up too.
            self.list_draft_refs(cx);
        }
        cx.notify();
    }

    /// Picks the first branch the search shows, or creates the one typed
    /// when none shows.
    fn pick_first_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.git.query.read(cx).value().to_string();
        let Some(refs) = self.git.draft.refs() else {
            return;
        };
        if let Some(first) = branches::filter(&refs.refs, &query).first() {
            let first = (*first).clone();
            self.pick_branch(first, window, cx);
        } else if let Some(name) = branches::new_branch(&query, &refs.refs, self.git.draft.choice())
        {
            self.create_branch(name, window, cx);
        }
    }

    /// Picks `picked` for the new thread: as the branch a new worktree
    /// starts from, or by checking it out where the thread works.
    fn pick_branch(&mut self, picked: VcsRef, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_opened(false, window, cx);
        let Some(root) = self.draft_root() else {
            return;
        };
        if self.git.draft.is_checking_out() {
            return;
        }
        match branches::pick(self.git.draft.choice(), &root, &picked) {
            Pick::Choose(choice) => self.set_draft_workspace(choice, cx),
            Pick::Checkout {
                cwd,
                ref_name,
                local_name,
                workspace,
            } => {
                if let Some(backend) = self.backend() {
                    backend.switch_ref(cwd, ref_name);
                    self.git.draft.check_out(workspace, local_name);
                }
            }
        }
        cx.notify();
    }

    /// Creates the branch `name` where the new thread works and checks it
    /// out.
    fn create_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_opened(false, window, cx);
        let Some(root) = self.draft_root() else {
            return;
        };
        if self.git.draft.is_checking_out() {
            return;
        }
        let choice = self.git.draft.choice();
        let workspace = choice.workspace.clone();
        let cwd = branches::checkout_folder(choice, &root).to_owned();
        if let Some(backend) = self.backend() {
            backend.create_ref(cwd, name.clone());
            self.git.draft.check_out(workspace, name);
        }
        cx.notify();
    }

    /// Takes in how a checkout for the new thread ended.
    pub(super) fn checked_out(
        &mut self,
        result: Result<Option<String>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.git.draft.checked_out(result) else {
            return;
        };
        if let Err(reason) = result {
            self.fail((t(cx).could_not_switch_branch)(&reason), cx);
        }
        // The folder's checked-out branch changed, or the thread moved.
        self.list_draft_refs(cx);
    }

    /// The line under the composer for a new thread: its workspace and
    /// branch controls. A started thread's machine, folder and branch are
    /// in the thread panel.
    pub(super) fn render_git_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.state.draft()?;
        self.draft_offers_git()
            .then(|| branch_toolbar::render(self, cx))
    }
}

impl branch_toolbar::Host for Workspace {
    fn branch_toolbar(&self, _: &App) -> branch_toolbar::Toolbar<'_> {
        let draft = &self.git.draft;
        let previous = self.state.draft().and_then(|project| {
            branches::previous_worktree(self.shell(), project, draft.worktree())
        });
        branch_toolbar::Toolbar {
            choice: draft.choice(),
            previous,
            refs: draft.refs(),
            first_read: draft.is_first_read(),
            reading: self.git.refs_read.is_some(),
            error: draft.read_error(),
            checking_out: draft.is_checking_out(),
            branch_open: self.git.branch_open,
            query: &self.git.query,
            workspace_focus: &self.git.workspace_focus,
        }
    }

    fn choose_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.set_draft_workspace(choice, cx);
    }

    fn workspace_picker_opened(
        workspace: &WeakEntity<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        super::settings::picker_opened(workspace, Picker::Workspace)
    }

    fn open_branch_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_opened(open, window, cx);
    }

    fn choose_branch(&mut self, picked: VcsRef, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_branch(picked, window, cx);
    }

    fn create_branch_named(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.create_branch(name, window, cx);
    }
}
