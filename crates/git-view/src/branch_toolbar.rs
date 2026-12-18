//! The line under the composer for a new thread, as upstream's branch
//! toolbar: where the thread works and on which branch, with the picker of
//! each.
//!
//! The view that holds the line, the workspace, reaches it through
//! [`Host`]: what the line reads of it and what it asks of it. Keeping the
//! choice, reading the branches and checking one out stay with the host.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::branches::{self, BranchLabel, Choice, PreviousWorktree, Refs, Workspace as Place};
use tern_protocol::vcs::VcsRef;
use tern_ui::look;
use tern_ui::look::SkeletonShape::{Line, Pill};

use crate::text::t;

/// What the line shows of the host's choice and branches.
pub struct Toolbar<'a> {
    /// Where the new thread works and on which branch.
    pub choice: &'a Choice,
    /// The worktree of the project's latest thread, other than the one
    /// chosen, which the thread can work in again.
    pub previous: Option<PreviousWorktree>,
    /// The branches listed, once they arrived.
    pub refs: Option<&'a Refs>,
    /// Whether the branches are being read for a folder with no answer and
    /// no error yet.
    pub first_read: bool,
    /// Whether a read of the branches is under way.
    pub reading: bool,
    /// Why the last read of the branches failed.
    pub error: Option<&'a str>,
    /// Whether a branch is being checked out for the thread.
    pub checking_out: bool,
    /// Whether the branch picker is open.
    pub branch_open: bool,
    /// The branch picker's search field.
    pub query: &'a Entity<InputState>,
    /// The workspace picker's trigger, which a shortcut opens.
    pub workspace_focus: &'a FocusHandle,
}

/// What the workspace gives the line and what the line asks of it.
pub trait Host: Sized + 'static {
    /// The choice and the branches as the line shows them now.
    fn branch_toolbar(&self, cx: &App) -> Toolbar<'_>;
    /// Sets where the new thread works.
    fn choose_workspace(&mut self, choice: Choice, cx: &mut Context<Self>);
    /// What runs when the workspace picker opens or closes.
    fn workspace_picker_opened(
        host: &WeakEntity<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static;
    /// Opens the branch picker, or closes it.
    fn open_branch_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>);
    /// Picks `picked` for the new thread.
    fn choose_branch(&mut self, picked: VcsRef, window: &mut Window, cx: &mut Context<Self>);
    /// Creates the branch `name` where the new thread works and checks it
    /// out.
    fn create_branch_named(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>);
}

/// The line under the composer for a new thread: its workspace and branch
/// controls.
pub fn render<H: Host>(host: &H, cx: &mut Context<H>) -> AnyElement {
    let t = t(cx);
    let toolbar = host.branch_toolbar(cx);
    let choice = toolbar.choice;
    let previous = toolbar.previous;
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
        let (opened, workspace, choice) = (workspace.clone(), workspace.clone(), choice.clone());
        Button::new("workspace-picker")
            .ghost()
            .xsmall()
            .icon(Icon::empty().path(icon))
            .label(format!("{workspace_label} ▾"))
            .tooltip(t.choose_workspace)
            .track_focus(toolbar.workspace_focus)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                let t = crate::text::t(cx);
                let item = |label: String, checked: bool, next: Choice| {
                    let workspace = workspace.clone();
                    PopupMenuItem::new(label)
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            let next = next.clone();
                            let _ =
                                workspace.update(cx, |this, cx| this.choose_workspace(next, cx));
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
            .on_open_change(H::workspace_picker_opened(&opened))
    };
    let branch_label = match branches::branch_label(choice, toolbar.refs) {
        BranchLabel::Branch(branch) => branch,
        BranchLabel::From(branch) => (t.branch_from)(&branch),
        BranchLabel::None => t.select_branch.to_owned(),
    };
    let checking_out = toolbar.checking_out;
    let branch_picker = {
        let (opened, content) = (workspace.clone(), workspace.clone());
        Popover::new("branch-picker")
            .anchor(Anchor::BottomLeft)
            .open(toolbar.branch_open)
            .track_focus(&toolbar.query.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = opened.update(cx, |this, cx| this.open_branch_picker(*open, window, cx));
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
    git_line()
        .child(workspace_picker)
        .child(branch_picker)
        .into_any_element()
}

/// The line under the composer, lined up with it.
fn git_line() -> Div {
    h_flex().gap_2().px_4().pb_2().mt(px(-8.)).text_xs()
}

/// What the branch picker shows: the search field, the branches it finds,
/// and the branch it would create.
fn branch_list<H: Host>(workspace: &WeakEntity<H>, cx: &mut App) -> AnyElement {
    let Some(this) = workspace.upgrade() else {
        return div().into_any_element();
    };
    let this = this.read(cx);
    let toolbar = this.branch_toolbar(cx);
    let t = t(cx);
    let theme = cx.theme();
    let query = toolbar.query.read(cx).value().to_string();
    let refs = toolbar.refs;
    let found: Vec<VcsRef> = refs
        .map(|refs| {
            branches::filter(&refs.refs, &query)
                .into_iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let create = refs.and_then(|refs| branches::new_branch(&query, &refs.refs, toolbar.choice));
    let selected = match &toolbar.choice.workspace {
        Place::Worktree(_) => refs.and_then(Refs::current).map(str::to_owned),
        Place::NewWorktree => toolbar.choice.branch.clone().or_else(|| {
            refs.and_then(|refs| branches::default_base(&refs.refs))
                .map(str::to_owned)
        }),
        _ => toolbar
            .choice
            .branch
            .clone()
            .or_else(|| refs.and_then(Refs::current).map(str::to_owned)),
    };
    let first_read = toolbar.first_read;
    let refreshing = toolbar.reading && !first_read;
    let error = toolbar.error.map(str::to_owned);
    let empty = refs.is_some() && found.is_empty() && create.is_none();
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
                let _ = workspace.update(cx, |this, cx| this.choose_branch(picked, window, cx));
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
                let _ = workspace.update(cx, |this, cx| this.create_branch_named(name, window, cx));
            })
    });
    v_flex()
        .w(px(300.))
        .gap_1()
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(toolbar.query).small()),
                )
                .when(refreshing, |this| {
                    this.child(
                        div()
                            .id("branches-refreshing")
                            .role(Role::ProgressIndicator)
                            .aria_label(t.loading_branches)
                            .child(Spinner::new().small()),
                    )
                }),
        )
        .children(error.map(|error| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
        }))
        .child(
            v_flex()
                .id("branches")
                .max_h(px(280.))
                .overflow_y_scroll()
                .when(first_read, |this| {
                    this.child(branch_skeleton(t.loading_branches, cx))
                })
                .children(rows),
        )
        .children(create_row)
        .when(empty, |this| {
            this.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .child(t.no_matching_branches),
            )
        })
        .into_any_element()
}

fn branch_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("branches-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .children([0.31, 0.57, 0.46, 0.53, 0.36].map(|width| {
            h_flex()
                .h(px(28.))
                .px_2()
                .gap_2()
                .child(look::skeleton(Pill, cx).size_2().mx_0p5().flex_none())
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
        }))
}
