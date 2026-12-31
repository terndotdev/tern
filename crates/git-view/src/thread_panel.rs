//! The thread panel's work space and Git sections, as upstream's
//! `ThreadDetailsPanel` shows them: the machine and folder the thread runs
//! in, its branch, pull request and changes, and the row of its Git
//! actions. The app reads the thread's state and passes it in, and what the
//! rows of the Git section ask goes by [`Asks`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::branches;
use tern_git::git_actions::{self, Progress, Reason, Summary};
use tern_git::pull_request::DisplayState;
use tern_protocol::git::StackedAction;
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::vcs::VcsStatus;
use tern_ui::Sends;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide, Spinner};

use crate::git_actions::{action_icon, action_label, menu_label, progress_label, reason_text};
use crate::pull_request_panel::{state_icon, tone_color};
use crate::text::t;

/// To show the thread's pull request.
pub struct ShowPullRequest;
/// To show the changes in the thread's folder.
pub struct ShowChanges;
/// To run this action, which the row or its menu calls `label`.
pub struct Run {
    pub action: StackedAction,
    pub label: &'static str,
}
/// Why the row's action runs nothing now.
pub struct Explain(pub Reason);
/// To stash the folder's changes.
pub struct StashChanges;
/// To show the stashes.
pub struct ShowStashes;

/// What the Git section can ask for.
#[derive(Clone)]
pub struct Asks {
    show_pull_request: Sends<ShowPullRequest>,
    show_changes: Sends<ShowChanges>,
    run: Sends<Run>,
    explain: Sends<Explain>,
    stash_changes: Sends<StashChanges>,
    show_stashes: Sends<ShowStashes>,
}

impl Asks {
    pub fn new(
        show_pull_request: Sends<ShowPullRequest>,
        show_changes: Sends<ShowChanges>,
        run: Sends<Run>,
        explain: Sends<Explain>,
        stash_changes: Sends<StashChanges>,
        show_stashes: Sends<ShowStashes>,
    ) -> Self {
        Self {
            show_pull_request,
            show_changes,
            run,
            explain,
            stash_changes,
            show_stashes,
        }
    }
}

/// The machine the thread runs on and its folder, and the summary the
/// section's heading carries: the machine's name. `None` with neither.
pub fn workspace_section(
    machine: Option<String>,
    folder: Option<String>,
    worktree: bool,
    cx: &App,
) -> Option<(AnyElement, String)> {
    let git = t(cx);
    if machine.is_none() && folder.is_none() {
        return None;
    }
    let summary = machine.clone().unwrap_or_default();
    let muted = cx.theme().muted_foreground;
    let folder_row = folder.map(|path| {
        let name = SharedString::from(branches::folder_name(&path).to_owned());
        let icon = if worktree {
            Lucide::FolderGit2
        } else {
            Lucide::Folder
        };
        look::thread_panel_icon_row(icon.into(), name, cx)
            .id("thread-panel-folder")
            .when(worktree, |this| {
                this.child(look::thread_panel_end_text(git.worktree.into(), muted))
            })
            .live_tooltip(path)
    });
    let body = v_flex()
        .children(machine.map(|name| {
            look::thread_panel_icon_row(Lucide::Laptop.into(), SharedString::from(name), cx)
        }))
        .children(folder_row)
        .into_any_element();
    Some((body, summary))
}

/// What the Git section shows of the thread.
pub struct GitPanel<'a> {
    /// The branch, as the sidebar's hover card names it.
    pub branch: SharedString,
    /// Where the checkout differs from the branch the thread recorded.
    pub recorded: Option<String>,
    /// The folder's status, when it is a repository.
    pub status: Option<&'a VcsStatus>,
    pub pull_request: Option<ThreadPullRequestLink>,
    pub action: Option<ActionRow<'a>>,
}

/// The row of the Git actions.
pub enum ActionRow<'a> {
    /// One runs in the thread's folder, and is this far.
    Running(&'a Progress),
    Offered(Offered<'a>),
}

/// The branch, its pull request, the changes and the Git actions, and the
/// summary the section's heading carries: how far the branch is from its
/// upstream, or its name.
pub fn git_section(panel: GitPanel<'_>, asks: &Asks, cx: &App) -> (AnyElement, String) {
    let GitPanel {
        branch,
        recorded,
        status,
        pull_request,
        action,
    } = panel;
    let t = t(cx);
    let theme = cx.theme();
    let (muted, success, danger, hover) = (
        theme.muted_foreground,
        theme.success,
        theme.danger,
        theme.accent,
    );
    let mono = theme.mono_font_family.clone();
    let standing = status.and_then(|status| {
        if status.has_upstream {
            Some(format!("↑{} ↓{}", status.ahead_count, status.behind_count))
        } else if status.has_primary_remote && status.ref_name.is_some() {
            Some(t.not_on_remote.to_owned())
        } else {
            None
        }
    });
    let summary = standing.unwrap_or_else(|| branch.to_string());
    let branch_row = look::thread_panel_icon_row(
        Icon::empty().path("icons/git-branch.svg"),
        div()
            .min_w_0()
            .truncate()
            .font_family(mono.clone())
            .text_size(px(12.5))
            .child(branch)
            .into_any_element(),
        cx,
    );
    let checkout_context = recorded.map(|recorded| {
        let warning = cx.theme().warning;
        look::thread_panel_icon_row(
            Icon::empty()
                .path("icons/circle-alert.svg")
                .text_color(warning),
            div()
                .min_w_0()
                .truncate()
                .child(recorded)
                .into_any_element(),
            cx,
        )
    });
    let pull_request = pull_request.map(|link| {
        let state = link
            .snapshot
            .as_ref()
            .map_or(DisplayState::Open, |snapshot| {
                DisplayState::of(snapshot.state, snapshot.is_draft)
            });
        let color = tone_color(state.tone(), cx);
        let title = link
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.title.clone())
            .unwrap_or_default();
        look::thread_panel_icon_row(
            Icon::empty().path(state_icon(state)).text_color(color),
            h_flex()
                .min_w_0()
                .gap_1p5()
                .child(
                    div()
                        .flex_none()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(muted)
                        .child(format!("#{}", link.number)),
                )
                .child(div().min_w_0().truncate().child(title))
                .into_any_element(),
            cx,
        )
        .id("thread-panel-pull-request")
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click({
            let show = asks.show_pull_request.clone();
            move |_, _, cx| show.send(ShowPullRequest, cx)
        })
    });
    let changes = status.map(|status| {
        let tree = &status.working_tree;
        let files = tree.files.len();
        look::thread_panel_icon_row(
            Lucide::FileDiff.into(),
            SharedString::from(if files == 0 && !status.has_working_tree_changes {
                t.no_changes.to_owned()
            } else {
                (t.panel_files_changed)(files)
            }),
            cx,
        )
        .id("thread-panel-changes")
        .debug_selector(|| "thread-panel-changes".into())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when(tree.insertions > 0 || tree.deletions > 0, |this| {
            this.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .font_family(mono.clone())
                    .text_xs()
                    .child(
                        div()
                            .text_color(success)
                            .child(format!("+{}", tree.insertions)),
                    )
                    .child(
                        div()
                            .text_color(danger)
                            .child(format!("−{}", tree.deletions)),
                    ),
            )
        })
        .on_click({
            let show = asks.show_changes.clone();
            move |_, _, cx| show.send(ShowChanges, cx)
        })
    });
    let body = v_flex()
        .child(branch_row)
        .children(checkout_context)
        .children(pull_request)
        .children(changes)
        .children(action.map(|action| match action {
            ActionRow::Running(progress) => running_action_row(progress, cx),
            ActionRow::Offered(offered) => action_row(offered, asks, cx),
        }))
        .into_any_element();
    (body, summary)
}

/// The Git action row while an action runs in the thread's folder: a
/// spinner in the icon's place, saying what runs.
fn running_action_row(progress: &Progress, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let label = progress_label(progress, cx);
    let tooltip = match &progress.output {
        Some(output) => format!("{label}: {output}"),
        None => label.clone(),
    };
    let spinner = div()
        .size_4()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_color(muted)
        .child(Spinner::new().small())
        .into_any_element();
    look::thread_panel_row(spinner, SharedString::from(label), cx)
        .id("git-action")
        .live_tooltip(tooltip)
        .into_any_element()
}

/// What the Git action row shows when no action runs in the thread's
/// folder.
pub struct Offered<'a> {
    pub status: &'a VcsStatus,
    /// Whether an action runs in another folder.
    pub busy: bool,
    /// Why the status shown may be out of date, while it is read again.
    pub unsettled: Option<Reason>,
    /// Whether the menu offers the stashes, and whether the changes can be
    /// stashed now. `None` for a server on another machine.
    pub stashes: Option<bool>,
    /// What the last action in the folder did, for a while.
    pub report: Option<&'a Summary>,
}

/// The Git control of the thread on screen, a row of the Git section: the
/// action its folder's state suggests, with the others in its menu, and
/// what the last one did under it.
fn action_row(offered: Offered<'_>, asks: &Asks, cx: &App) -> AnyElement {
    let Offered {
        status,
        busy,
        unsettled,
        stashes,
        report,
    } = offered;
    let t = t(cx);
    let theme = cx.theme();
    let (muted, hover) = (theme.muted_foreground, theme.accent);
    let (quick, items) = git_actions::offers(status, busy, unsettled);
    let label = action_label(quick.label, cx);
    let menu_asks = asks.clone();
    let more = Button::new("git-actions-menu")
        .ghost()
        .xsmall()
        .icon(IconName::ChevronDown)
        .tooltip(t.git_more_actions)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
            let menu = items.iter().fold(menu, |menu, (item, enabled)| {
                let (action, run) = (item.action(), menu_asks.run.clone());
                let label = menu_label(*item, cx);
                menu.item(
                    PopupMenuItem::new(label)
                        .disabled(!enabled)
                        .on_click(move |_, _, cx| run.send(Run { action, label }, cx)),
                )
            });
            let Some(can_stash) = stashes else {
                return menu;
            };
            let t = crate::text::t(cx);
            let stash = menu_asks.stash_changes.clone();
            let show = menu_asks.show_stashes.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new(t.stash_changes_ellipsis)
                        .disabled(!can_stash)
                        .on_click(move |_, _, cx| stash.send(StashChanges, cx)),
                )
                .item(
                    PopupMenuItem::new(t.show_stashes)
                        .on_click(move |_, _, cx| show.send(ShowStashes, cx)),
                )
        });
    // The action as a row of the panel, with why it cannot run in its
    // tooltip and the other actions behind the chevron at its end.
    let tip = quick.reason.map(|reason| reason_text(reason, cx));
    let (run, explain) = (asks.run.clone(), asks.explain.clone());
    let line = look::thread_panel_icon_row(action_icon(quick.label).into(), label, cx)
        .id("git-action")
        .debug_selector(|| "git-action".into())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when_some(tip, |this, reason| this.live_tooltip(reason))
        .on_click(move |_, _, cx| match (quick.action, quick.reason) {
            (Some(action), _) => run.send(Run { action, label }, cx),
            // Nothing to run says why, as upstream's hint does.
            (None, Some(reason)) => explain.send(Explain(reason), cx),
            (None, None) => {}
        })
        .child(more);
    let report = report.map(|summary| {
        // Under the label, past the icon's column.
        div()
            .pl(px(36.))
            .pr(px(10.))
            .pb_1()
            .min_w_0()
            .truncate()
            .text_xs()
            .text_color(muted)
            .child((t.git_report)(summary))
    });
    v_flex()
        .min_w_0()
        .child(line)
        .children(report)
        .into_any_element()
}
