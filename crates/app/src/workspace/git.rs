//! Where a new thread works and on which branch. The line under the
//! composer that shows it, upstream's branch toolbar, is
//! `tern_git_view::branch_toolbar`, which reaches the choice through its
//! `Host`.

use tern_core::RpcError;
use tern_git::branches::{self, Choice, Pick, Refs, Workspace as Place};
use tern_git_view::branch_toolbar;
use tern_protocol::server::ThreadEnvMode;
use tern_protocol::vcs::VcsRef;

use super::*;
use tern_git_view::text::t;

/// The new thread's workspace and branch, and the branches to pick from.
pub(super) struct DraftGit {
    pub(super) choice: Choice,
    workspace_overridden: bool,
    refs: Option<BranchRead>,
    refs_read: Option<Task<()>>,
    /// Where the thread works once the checkout under way lands, and the
    /// branch to take when the server names none.
    checking_out: Option<(Place, String)>,
    /// Whether the branch picker is open.
    branch_open: bool,
    /// The branch picker's search field.
    query: Entity<InputState>,
    /// The workspace picker's trigger, which a shortcut opens.
    pub(super) workspace_focus: FocusHandle,
    _query_events: Subscription,
}

struct BranchRead {
    folder: String,
    answer: Option<Refs>,
    error: Option<String>,
}

impl BranchRead {
    fn start(read: &mut Option<Self>, folder: String) {
        if read.as_ref().is_none_or(|read| read.folder != folder) {
            *read = Some(Self {
                folder,
                answer: None,
                error: None,
            });
        }
    }

    fn shows_skeleton(&self) -> bool {
        self.answer.is_none() && self.error.is_none()
    }

    fn finish(&mut self, result: Result<Refs, String>) {
        match result {
            Ok(answer) => {
                self.answer = Some(answer);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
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
            choice: Choice::default(),
            workspace_overridden: false,
            refs: None,
            refs_read: None,
            checking_out: None,
            branch_open: false,
            query,
            workspace_focus: cx.focus_handle(),
            _query_events: query_events,
        }
    }

    /// Forgets the choice and the branches, for another new thread.
    pub(super) fn reset(&mut self) {
        self.choice = Choice::default();
        self.workspace_overridden = false;
        self.refs = None;
        self.refs_read = None;
        self.checking_out = None;
        self.branch_open = false;
    }

    /// The branches listed, once they arrived.
    pub(super) fn refs(&self) -> Option<&Refs> {
        self.refs.as_ref()?.answer.as_ref()
    }

    /// Whether the project is in a repository, once that is known.
    fn is_repo(&self) -> bool {
        self.refs().is_some_and(|refs| refs.is_repo)
    }

    pub(super) fn relocalize(&self, placeholder: &'static str, window: &mut Window, cx: &mut App) {
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
}

impl Workspace {
    /// The folder of the project the new thread starts in.
    pub(super) fn draft_root(&self) -> Option<String> {
        let draft = self.draft.as_ref()?;
        self.shell()
            .projects
            .iter()
            .find(|project| &project.id == draft)
            .map(|project| project.workspace_root.clone())
    }

    pub(super) fn apply_draft_workspace_default(&mut self) {
        let Some(draft) = &self.draft else {
            return;
        };
        if self.git.workspace_overridden {
            return;
        }
        let project = self
            .shell()
            .projects
            .iter()
            .find(|project| &project.id == draft);
        let mode = tern_composer::new_thread::default_workspace(project, self.server_config());
        self.git.choice.workspace = if mode == Some(ThreadEnvMode::Worktree)
            && self.git.refs().is_none_or(|refs| refs.is_repo)
        {
            Place::NewWorktree
        } else {
            Place::Local
        };
    }

    /// Whether the new thread on screen can choose its workspace and branch:
    /// its project is in a repository.
    pub(super) fn draft_offers_git(&self) -> bool {
        self.draft.is_some()
            && (self.git.branch_open
                || matches!(self.git.choice.workspace, Place::Worktree(_))
                || self.git.is_repo())
    }

    /// Asks for the branches of the folder the new thread works in.
    pub(super) fn list_draft_refs(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.draft_refs_folder() else {
            return;
        };
        let answer = self
            .backend()
            .map(|backend| backend.find_refs(folder.clone()));
        BranchRead::start(&mut self.git.refs, folder);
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
        let listed = self.git.refs.as_ref().map(|read| read.folder.as_str());
        if folder.as_deref() != listed {
            if folder.is_some() {
                self.list_draft_refs(cx);
            } else {
                self.git.refs = None;
                self.git.refs_read = None;
                self.git.branch_open = false;
            }
        }
    }

    fn draft_refs_folder(&self) -> Option<String> {
        let root = self.draft_root()?;
        Some(branches::checkout_folder(&self.git.choice, &root).to_owned())
    }

    fn finish_draft_refs(&mut self, result: Result<Refs, String>) {
        if let Some(read) = self.git.refs.as_mut() {
            read.finish(result);
        }
        self.git.refs_read = None;
        self.apply_draft_workspace_default();
    }

    /// Sets where the new thread works, which lists that folder's branches.
    pub(super) fn set_draft_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.git.workspace_overridden = true;
        let moved = choice.workspace != self.git.choice.workspace;
        self.git.choice = choice;
        if moved {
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
        let Some(project) = self.draft.clone() else {
            return;
        };
        let current = match &self.git.choice.workspace {
            Place::Worktree(path) => Some(path.as_str()),
            _ => None,
        };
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
        let Some(refs) = self.git.refs() else {
            return;
        };
        if let Some(first) = branches::filter(&refs.refs, &query).first() {
            let first = (*first).clone();
            self.pick_branch(first, window, cx);
        } else if let Some(name) = branches::new_branch(&query, &refs.refs, &self.git.choice) {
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
        if self.git.checking_out.is_some() {
            return;
        }
        match branches::pick(&self.git.choice, &root, &picked) {
            Pick::Choose(choice) => self.set_draft_workspace(choice, cx),
            Pick::Checkout {
                cwd,
                ref_name,
                local_name,
                workspace,
            } => {
                if let Some(backend) = self.backend() {
                    backend.switch_ref(cwd, ref_name);
                    self.git.workspace_overridden = true;
                    self.git.checking_out = Some((workspace, local_name));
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
        if self.git.checking_out.is_some() {
            return;
        }
        let cwd = branches::checkout_folder(&self.git.choice, &root).to_owned();
        if let Some(backend) = self.backend() {
            backend.create_ref(cwd, name.clone());
            self.git.workspace_overridden = true;
            self.git.checking_out = Some((self.git.choice.workspace.clone(), name));
        }
        cx.notify();
    }

    /// Takes in how a checkout for the new thread ended.
    pub(super) fn checked_out(
        &mut self,
        result: Result<Option<String>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((workspace, fallback)) = self.git.checking_out.take() else {
            return;
        };
        match result {
            Ok(branch) => {
                let moved = workspace != self.git.choice.workspace;
                self.git.choice = Choice {
                    workspace,
                    branch: Some(branch.unwrap_or(fallback)),
                };
                if !moved {
                    // The folder's checked-out branch changed.
                    self.list_draft_refs(cx);
                    return;
                }
            }
            Err(reason) => {
                self.error = Some((t(cx).could_not_switch_branch)(&reason).into());
            }
        }
        self.list_draft_refs(cx);
    }

    /// The line under the composer for a new thread: its workspace and
    /// branch controls. A started thread's machine, folder and branch are
    /// in the thread panel.
    pub(super) fn render_git_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.draft.as_ref()?;
        self.draft_offers_git()
            .then(|| branch_toolbar::render(self, cx))
    }
}

impl branch_toolbar::Host for Workspace {
    fn branch_toolbar(&self, _: &App) -> branch_toolbar::Toolbar<'_> {
        let current_worktree = match &self.git.choice.workspace {
            Place::Worktree(path) => Some(path.as_str()),
            _ => None,
        };
        let previous = self.draft.as_ref().and_then(|project| {
            branches::previous_worktree(self.shell(), project, current_worktree)
        });
        let read = self.git.refs.as_ref();
        branch_toolbar::Toolbar {
            choice: &self.git.choice,
            previous,
            refs: self.git.refs(),
            first_read: read.is_some_and(BranchRead::shows_skeleton),
            reading: self.git.refs_read.is_some(),
            error: read.and_then(|read| read.error.as_deref()),
            checking_out: self.git.checking_out.is_some(),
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

#[cfg(test)]
mod tests {
    use super::{BranchRead, Refs};

    #[test]
    fn branch_refresh_retains_an_empty_answer_for_the_same_folder() {
        let mut read = None;
        BranchRead::start(&mut read, "/project".into());
        assert!(read.as_ref().unwrap().shows_skeleton());
        read.as_mut().unwrap().finish(Ok(Refs {
            is_repo: true,
            refs: Vec::new(),
        }));
        BranchRead::start(&mut read, "/project".into());
        assert!(!read.as_ref().unwrap().shows_skeleton());
        assert!(
            read.as_ref()
                .unwrap()
                .answer
                .as_ref()
                .unwrap()
                .refs
                .is_empty()
        );
        read.as_mut()
            .unwrap()
            .finish(Err("Could not list branches".into()));
        assert!(read.as_ref().unwrap().answer.is_some());

        BranchRead::start(&mut read, "/worktree".into());
        assert!(read.as_ref().unwrap().shows_skeleton());
        assert!(read.as_ref().unwrap().answer.is_none());
        read.as_mut()
            .unwrap()
            .finish(Err("Could not list branches".into()));
        assert!(!read.as_ref().unwrap().shows_skeleton());
    }
}
