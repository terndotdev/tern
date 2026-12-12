//! Where a new thread works and on which branch, and the line under the
//! composer that shows it, as upstream's branch toolbar does.

use tern_git::branches::{self, BranchLabel, Choice, Pick, Refs, Workspace as Place};
use tern_protocol::server::ThreadEnvMode;
use tern_protocol::vcs::{ListRefsResult, VcsRef};

use super::*;
use tern_git_view::text::t;

/// The new thread's workspace and branch, and the branches to pick from.
pub(super) struct DraftGit {
    pub(super) choice: Choice,
    workspace_overridden: bool,
    /// The folder last listed, with its branches.
    refs: Option<(String, Refs)>,
    /// The folder whose branches were asked for last.
    asked: Option<String>,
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
            asked: None,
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
        self.asked = None;
        self.checking_out = None;
        self.branch_open = false;
    }

    /// The branches listed, once they arrived.
    pub(super) fn refs(&self) -> Option<&Refs> {
        let asked = self.asked.as_ref()?;
        self.refs
            .as_ref()
            .filter(|(cwd, _)| cwd == asked)
            .map(|(_, refs)| refs)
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
            && (matches!(self.git.choice.workspace, Place::Worktree(_)) || self.git.is_repo())
    }

    /// Asks for the branches of the folder the new thread works in.
    pub(super) fn list_draft_refs(&mut self) {
        let Some(root) = self.draft_root() else {
            return;
        };
        let folder = branches::checkout_folder(&self.git.choice, &root).to_owned();
        if let Some(backend) = self.backend() {
            backend.list_refs(folder.clone());
        }
        self.git.asked = Some(folder);
    }

    /// Takes in the branches of `cwd`, unless the new thread has since moved
    /// to another folder. A folder that cannot be listed counts as no
    /// repository.
    pub(super) fn receive_refs(&mut self, cwd: String, result: Result<ListRefsResult, String>) {
        if self.git.asked.as_ref() != Some(&cwd) {
            return;
        }
        self.git.refs = match result {
            Ok(refs) => Some((cwd, Refs::from(refs))),
            Err(_) if self.git.choice.workspace == Place::NewWorktree => None,
            Err(_) => Some((cwd, Refs::default())),
        };
        self.apply_draft_workspace_default();
    }

    /// Sets where the new thread works, which lists that folder's branches.
    pub(super) fn set_draft_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.git.workspace_overridden = true;
        let moved = choice.workspace != self.git.choice.workspace;
        self.git.choice = choice;
        if moved {
            self.list_draft_refs();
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
            self.list_draft_refs();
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
    pub(super) fn checked_out(&mut self, result: Result<Option<String>, String>, cx: &mut App) {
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
                    self.list_draft_refs();
                    return;
                }
            }
            Err(reason) => {
                self.error = Some((t(cx).could_not_switch_branch)(&reason).into());
            }
        }
        self.list_draft_refs();
    }

    /// The line under the composer for a new thread: its workspace and
    /// branch controls. A started thread's machine, folder and branch are
    /// in the thread panel.
    pub(super) fn render_git_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.draft.as_ref()?;
        self.draft_offers_git()
            .then(|| self.render_draft_git(cx).into_any_element())
    }

    fn render_draft_git(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let choice = &self.git.choice;
        let project = self.draft.clone();
        let current_worktree = match &choice.workspace {
            Place::Worktree(path) => Some(path.clone()),
            _ => None,
        };
        let previous = project.as_ref().and_then(|project| {
            branches::previous_worktree(self.shell(), project, current_worktree.as_deref())
        });
        let (icon, workspace_label) = match &choice.workspace {
            Place::Local => ("icons/folder.svg", t.current_checkout.to_owned()),
            Place::NewWorktree => ("icons/folder-git-2.svg", t.new_worktree.to_owned()),
            Place::Worktree(path) => (
                "icons/folder-git.svg",
                (t.worktree_named)(branches::folder_name(path)),
            ),
        };
        let workspace = cx.weak_entity();
        let workspace_picker = {
            let (opened, workspace, choice) =
                (workspace.clone(), workspace.clone(), choice.clone());
            Button::new("workspace-picker")
                .ghost()
                .xsmall()
                .icon(Icon::empty().path(icon))
                .label(format!("{workspace_label} ▾"))
                .tooltip(t.choose_workspace)
                .track_focus(&self.git.workspace_focus)
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                    let t = tern_git_view::text::t(cx);
                    let item = |label: String, checked: bool, next: Choice| {
                        let workspace = workspace.clone();
                        PopupMenuItem::new(label)
                            .checked(checked)
                            .on_click(move |_, _, cx| {
                                let next = next.clone();
                                let _ = workspace
                                    .update(cx, |this, cx| this.set_draft_workspace(next, cx));
                            })
                    };
                    let local = Choice::default();
                    let new_worktree = Choice {
                        workspace: Place::NewWorktree,
                        branch: None,
                    };
                    menu.label(t.workspace_heading)
                        .item(item(
                            t.current_checkout.to_owned(),
                            choice.workspace == Place::Local,
                            local,
                        ))
                        .item(item(
                            t.new_worktree.to_owned(),
                            choice.workspace == Place::NewWorktree,
                            new_worktree,
                        ))
                        .when_some(
                            match &choice.workspace {
                                Place::Worktree(path) => Some(path.clone()),
                                _ => None,
                            },
                            |menu, path| {
                                let label = (t.worktree_named)(branches::folder_name(&path));
                                menu.item(item(label, true, choice.clone()))
                            },
                        )
                        .when_some(previous.clone(), |menu, previous| {
                            let label = t.previous_worktree.to_owned();
                            menu.item(item(label, false, previous.choice()))
                        })
                })
                .on_open_change(super::settings::picker_opened(&opened, Picker::Workspace))
        };
        let branch_label = match branches::branch_label(choice, self.git.refs()) {
            BranchLabel::Branch(branch) => branch,
            BranchLabel::From(branch) => (t.branch_from)(&branch),
            BranchLabel::None => t.select_branch.to_owned(),
        };
        let checking_out = self.git.checking_out.is_some();
        let branch_picker = {
            let (opened, content) = (workspace.clone(), workspace.clone());
            Popover::new("branch-picker")
                .anchor(Anchor::BottomLeft)
                .open(self.git.branch_open)
                .track_focus(&self.git.query.focus_handle(cx))
                .on_open_change(move |open, window, cx| {
                    let _ =
                        opened.update(cx, |this, cx| this.branch_picker_opened(*open, window, cx));
                })
                .trigger(
                    Button::new("branch-trigger")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/git-branch.svg"))
                        .label(format!("{branch_label} ▾"))
                        .tooltip(t.choose_branch)
                        .loading(checking_out)
                        .disabled(checking_out),
                )
                .content(move |_, _, cx| branch_list(&content, cx))
        };
        git_line().child(workspace_picker).child(branch_picker)
    }
}

/// The line under the composer, lined up with it.
fn git_line() -> Div {
    h_flex().gap_2().px_4().pb_2().mt(px(-8.)).text_xs()
}

/// What the branch picker shows: the search field, the branches it finds,
/// and the branch it would create.
fn branch_list(workspace: &WeakEntity<Workspace>, cx: &mut App) -> AnyElement {
    let Some(this) = workspace.upgrade() else {
        return div().into_any_element();
    };
    let this = this.read(cx);
    let t = t(cx);
    let theme = cx.theme();
    let query = this.git.query.read(cx).value().to_string();
    let refs = this.git.refs();
    let found: Vec<VcsRef> = refs
        .map(|refs| {
            branches::filter(&refs.refs, &query)
                .into_iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let create = refs.and_then(|refs| branches::new_branch(&query, &refs.refs, &this.git.choice));
    let selected = match &this.git.choice.workspace {
        Place::Worktree(_) => refs.and_then(Refs::current).map(str::to_owned),
        Place::NewWorktree => this.git.choice.branch.clone().or_else(|| {
            refs.and_then(|refs| branches::default_base(&refs.refs))
                .map(str::to_owned)
        }),
        _ => this
            .git
            .choice
            .branch
            .clone()
            .or_else(|| refs.and_then(Refs::current).map(str::to_owned)),
    };
    let note = match refs {
        None => Some(t.loading_branches),
        Some(_) if found.is_empty() && create.is_none() => Some(t.no_matching_branches),
        Some(_) => None,
    };
    let (hover, muted) = (theme.accent, theme.muted_foreground);
    let row = |id: ElementId| {
        h_flex()
            .id(id)
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
    };
    let rows = found.into_iter().enumerate().map(|(index, picked)| {
        let checked = selected.as_deref() == Some(picked.name.as_str());
        let elsewhere = picked.worktree_path.is_some() && !picked.current;
        let workspace = workspace.clone();
        row(ElementId::NamedInteger("branch".into(), index as u64))
            .child(div().w_3().flex_none().when(checked, |this| {
                this.child(Icon::new(IconName::Check).size_3())
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(picked.name.clone()),
            )
            .when(elsewhere, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_color(muted)
                        .child(t.checked_out_in_worktree),
                )
            })
            .on_click(move |_, window, cx| {
                let picked = picked.clone();
                let _ = workspace.update(cx, |this, cx| this.pick_branch(picked, window, cx));
            })
    });
    let create_row = create.map(|name| {
        let workspace = workspace.clone();
        row("create-branch".into())
            .child(Icon::empty().path("icons/git-branch-plus.svg").size_3())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child((t.create_branch)(&name)),
            )
            .on_click(move |_, window, cx| {
                let name = name.clone();
                let _ = workspace.update(cx, |this, cx| this.create_branch(name, window, cx));
            })
    });
    v_flex()
        .w(px(300.))
        .gap_1()
        .text_sm()
        .child(Input::new(&this.git.query).small())
        .child(
            v_flex()
                .id("branches")
                .max_h(px(280.))
                .overflow_y_scroll()
                .children(rows),
        )
        .children(create_row)
        .children(note.map(|note| div().px_2().py_1().text_xs().text_color(muted).child(note)))
        .into_any_element()
}
