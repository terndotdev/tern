//! The line under the composer for a new thread, as upstream's branch
//! toolbar: where the thread works and on which branch, with the picker of
//! each.
//!
//! The line is an entity, [`BranchToolbar`], as the branch picker is worked out
//! as its popover draws and with each letter typed, and gives the keys back at
//! once as it closes. What it shows is given to it as a [`Toolbar`], and what
//! the user picks goes by [`Asks`]. Whoever holds it keeps the choice, has the
//! branches read and has one checked out.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::branches::{self, BranchLabel, Choice, Refs, Workspace as Place};
use tern_git::draft::Toolbar;
use tern_protocol::vcs::VcsRef;
use tern_ui::Sends;
use tern_ui::look;
use tern_ui::look::SkeletonShape::{Line, Pill};

use crate::text::t;

/// To work there.
pub struct Work(pub Choice);
/// To have the branches read again, as the picker opens.
pub struct ReadBranches;
/// To work on this branch.
pub struct Pick(pub VcsRef);
/// To make this branch where the new thread works, and work on it.
pub struct Create(pub String);

/// What the line can ask for.
#[derive(Clone)]
pub struct Asks {
    work: Sends<Work>,
    read_branches: Sends<ReadBranches>,
    pick: Sends<Pick>,
    create: Sends<Create>,
}

impl Asks {
    pub fn new(
        work: Sends<Work>,
        read_branches: Sends<ReadBranches>,
        pick: Sends<Pick>,
        create: Sends<Create>,
    ) -> Self {
        Self {
            work,
            read_branches,
            pick,
            create,
        }
    }
}

/// Hears whether a picker opened or closed.
pub type OpenChanged = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// The line, with its pickers.
pub struct BranchToolbar {
    /// `None` while no new thread is on screen.
    shown: Option<(Toolbar, Asks)>,
    /// Whether the branch picker is open.
    is_open: bool,
    /// The branch picker's search field.
    query: Entity<InputState>,
    /// The workspace picker's trigger, which a shortcut opens.
    workspace_focus: FocusHandle,
    /// Hears of the workspace picker at once, to give the keys back.
    workspace_opened: OpenChanged,
    _query_events: Subscription,
}

impl BranchToolbar {
    pub fn new(workspace_opened: OpenChanged, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx).search_branches;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_events = cx.subscribe_in(&query, window, |this, _, event, _, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.pick_first(cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        Self {
            shown: None,
            is_open: false,
            query,
            workspace_focus: cx.focus_handle(),
            workspace_opened,
            _query_events: query_events,
        }
    }

    /// Shows this from now on, or nothing. Without a folder there are no branches to
    /// pick from, which closes the picker.
    pub fn show(&mut self, shown: Option<(Toolbar, Asks)>, cx: &mut Context<Self>) {
        self.is_open &= shown.as_ref().is_some_and(|(shown, _)| shown.has_folder);
        self.shown = shown;
        cx.notify();
    }

    /// Closes the branch picker, as for another new thread.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    pub fn workspace_focus(&self) -> &FocusHandle {
        &self.workspace_focus
    }

    pub fn relocalize(&self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = t(cx).search_branches;
        self.query.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }

    /// Opens the branch picker, or closes it.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_open(!self.is_open, window, cx);
    }

    fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = open;
        if open {
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
            // Branches made outside tern show up too.
            if let Some((_, asks)) = &self.shown {
                asks.read_branches.send(ReadBranches, cx);
            }
        }
        cx.notify();
    }

    fn pick(&mut self, picked: VcsRef, cx: &mut Context<Self>) {
        self.close(cx);
        if let Some((_, asks)) = &self.shown {
            asks.pick.send(Pick(picked), cx);
        }
    }

    fn create(&mut self, name: String, cx: &mut Context<Self>) {
        self.close(cx);
        if let Some((_, asks)) = &self.shown {
            asks.create.send(Create(name), cx);
        }
    }

    /// Picks the first branch the search shows, or creates the one typed when none
    /// shows.
    fn pick_first(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().to_string();
        let Some((shown, _)) = &self.shown else {
            return;
        };
        let Some(refs) = &shown.refs else {
            return;
        };
        let first = branches::filter(&refs.refs, &query).first().copied();
        if let Some(first) = first.cloned() {
            self.pick(first, cx);
        } else if let Some(name) = branches::new_branch(&query, &refs.refs, &shown.choice) {
            self.create(name, cx);
        }
    }
}

impl Render for BranchToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.shown {
            Some((shown, asks)) => self.render_line(shown, asks, cx),
            None => div(),
        }
    }
}

impl BranchToolbar {
    /// The workspace and branch controls.
    fn render_line(&self, toolbar: &Toolbar, asks: &Asks, cx: &Context<Self>) -> Div {
        let t = t(cx);
        let choice = &toolbar.choice;
        let previous = toolbar.previous.clone();
        let (icon, workspace_label) = match &choice.workspace {
            Place::Local => ("icons/folder.svg", t.current_checkout.to_owned()),
            Place::NewWorktree => ("icons/folder-git-2.svg", t.new_worktree.to_owned()),
            Place::Worktree(path) => (
                "icons/folder-git.svg",
                (t.worktree_named)(branches::folder_name(path)),
            ),
        };
        let workspace_picker = {
            let (work, choice) = (asks.work.clone(), choice.clone());
            let opened = self.workspace_opened.clone();
            Button::new("workspace-picker")
                .ghost()
                .xsmall()
                .icon(Icon::empty().path(icon))
                .label(format!("{workspace_label} ▾"))
                .tooltip(t.choose_workspace)
                .track_focus(&self.workspace_focus)
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
                    let t = crate::text::t(cx);
                    let item = |label: String, checked: bool, next: Choice| {
                        let work = work.clone();
                        PopupMenuItem::new(label)
                            .checked(checked)
                            .on_click(move |_, _, cx| work.send(Work(next.clone()), cx))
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
                .on_open_change(move |open, window, cx| opened(open, window, cx))
        };
        let branch_label = match branches::branch_label(choice, toolbar.refs.as_deref()) {
            BranchLabel::Branch(branch) => branch,
            BranchLabel::From(branch) => (t.branch_from)(&branch),
            BranchLabel::None => t.select_branch.to_owned(),
        };
        let checking_out = toolbar.checking_out;
        let branch_picker = {
            let content = cx.weak_entity();
            Popover::new("branch-picker")
                .anchor(Anchor::BottomLeft)
                .open(self.is_open)
                .track_focus(&self.query.focus_handle(cx))
                .on_open_change(cx.listener(|this, open, window, cx| {
                    this.set_open(*open, window, cx);
                }))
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
fn branch_list(line: &WeakEntity<BranchToolbar>, cx: &mut App) -> AnyElement {
    let Some(this) = line.upgrade() else {
        return div().into_any_element();
    };
    let this = this.read(cx);
    let Some((toolbar, _)) = &this.shown else {
        return div().into_any_element();
    };
    let t = t(cx);
    let theme = cx.theme();
    let query = this.query.read(cx).value().to_string();
    let refs = toolbar.refs.as_deref();
    let found: Vec<VcsRef> = refs
        .map(|refs| {
            branches::filter(&refs.refs, &query)
                .into_iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let create = refs.and_then(|refs| branches::new_branch(&query, &refs.refs, &toolbar.choice));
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
    let error = toolbar.error.clone();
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
        let line = line.clone();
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
            .on_click(move |_, _, cx| {
                let picked = picked.clone();
                let _ = line.update(cx, |this, cx| this.pick(picked, cx));
            })
    });
    let create_row = create.map(|name| {
        let line = line.clone();
        row("create-branch".into())
            .child(Icon::empty().path("icons/git-branch-plus.svg").size_3())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child((t.create_branch)(&name)),
            )
            .on_click(move |_, _, cx| {
                let name = name.clone();
                let _ = line.update(cx, |this, cx| this.create(name, cx));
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
                        .child(Input::new(&this.query).small()),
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
