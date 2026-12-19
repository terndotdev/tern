//! The thread panel's work space and Git sections, as upstream's
//! `ThreadDetailsPanel` shows them: the machine and folder the thread runs
//! in, its branch, pull request and changes, and the row of its Git
//! actions. The app reads the thread's state and passes it in, and
//! [`Host`] runs what the rows ask for.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::branches;
use tern_git::git_actions::{self, Progress, Reason, Summary};
use tern_git::pull_request::DisplayState;
use tern_protocol::git::StackedAction;
use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::vcs::VcsStatus;
use tern_ui::look::{self, Lucide, Spinner};

use crate::git_actions::{action_icon, action_label, menu_label, progress_label, reason_text};
use crate::pull_request_panel::{state_icon, tone_color};
use crate::text::t;

/// What the Git section and its action row ask of the app.
pub trait Host: Sized + 'static {
    /// Shows the thread's pull request.
    fn show_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Shows the changes in the thread's folder.
    fn show_changes(&mut self, cx: &mut Context<Self>);
    /// Starts `action`, which the row or its menu called `label`.
    fn start_git_action(
        &mut self,
        action: StackedAction,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// A click on an action while the status shown may be out of date.
    fn git_click_unsettled(&mut self, reason: Reason, cx: &mut Context<Self>);
    /// Says why the row's action runs nothing, or clears what it said.
    fn show_git_notice(&mut self, notice: Option<SharedString>, cx: &mut Context<Self>);
    /// Asks for the message of a stash of the folder's changes.
    fn stash_changes(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Shows the Source Control tab with the stashes.
    fn show_stashes(&mut self, cx: &mut Context<Self>);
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
            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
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
pub struct GitSection<'a> {
    /// The branch, as the sidebar's hover card names it.
    pub branch: SharedString,
    /// Where the checkout differs from the branch the thread recorded.
    pub recorded: Option<String>,
    /// The folder's status, when it is a repository.
    pub status: Option<&'a VcsStatus>,
    pub pull_request: Option<ThreadPullRequestLink>,
    /// The row of the Git actions, from [`action_row`] or
    /// [`running_action_row`].
    pub actions: Option<AnyElement>,
}

/// The branch, its pull request, the changes and the Git actions, and the
/// summary the section's heading carries: how far the branch is from its
/// upstream, or its name.
pub fn git_section<H: Host>(section: GitSection<'_>, cx: &mut Context<H>) -> (AnyElement, String) {
    let GitSection {
        branch,
        recorded,
        status,
        pull_request,
        actions,
    } = section;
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
        .on_click(cx.listener(|this, _, window, cx| this.show_pull_request(window, cx)))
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
        .on_click(cx.listener(|this, _, _, cx| this.show_changes(cx)))
    });
    let body = v_flex()
        .child(branch_row)
        .children(checkout_context)
        .children(pull_request)
        .children(changes)
        .children(actions)
        .into_any_element();
    (body, summary)
}

/// The Git action row while an action runs in the thread's folder: a
/// spinner in the icon's place, saying what runs.
pub fn running_action_row(progress: &Progress, cx: &App) -> AnyElement {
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
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .into_any_element()
}

/// What the Git action row shows when no action runs in the thread's
/// folder.
pub struct ActionRow<'a> {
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
pub fn action_row<H: Host>(state: ActionRow<'_>, cx: &mut Context<H>) -> AnyElement {
    let ActionRow {
        status,
        busy,
        unsettled,
        stashes,
        report,
    } = state;
    let t = t(cx);
    let theme = cx.theme();
    let (muted, hover) = (theme.muted_foreground, theme.accent);
    let (quick, items) = git_actions::offers(status, busy, unsettled);
    let label = action_label(quick.label, cx);
    let reason = quick.reason.map(|reason| reason_text(reason, cx));
    let host = cx.weak_entity();
    let more = Button::new("git-actions-menu")
        .ghost()
        .xsmall()
        .icon(IconName::ChevronDown)
        .tooltip(t.git_more_actions)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
            let menu = items.iter().fold(menu, |menu, (item, enabled)| {
                let (item, host) = (*item, host.clone());
                let label = menu_label(item, cx);
                menu.item(PopupMenuItem::new(label).disabled(!enabled).on_click(
                    move |_, window, cx| {
                        let _ = host.update(cx, |this, cx| {
                            this.start_git_action(item.action(), label, window, cx)
                        });
                    },
                ))
            });
            let Some(can_stash) = stashes else {
                return menu;
            };
            let t = crate::text::t(cx);
            let (stash, show) = (host.clone(), host.clone());
            menu.separator()
                .item(
                    PopupMenuItem::new(t.stash_changes_ellipsis)
                        .disabled(!can_stash)
                        .on_click(move |_, window, cx| {
                            let _ = stash.update(cx, |this, cx| this.stash_changes(window, cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(t.show_stashes).on_click(move |_, _, cx| {
                        let _ = show.update(cx, |this, cx| this.show_stashes(cx));
                    }),
                )
        });
    // The action as a row of the panel, with why it cannot run in its
    // tooltip and the other actions behind the chevron at its end.
    let tip = reason;
    let line = look::thread_panel_icon_row(action_icon(quick.label).into(), label, cx)
        .id("git-action")
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when_some(tip, |this, reason| {
            this.tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
        })
        .on_click(cx.listener(move |this, _, window, cx| match quick.action {
            Some(action) => this.start_git_action(action, label, window, cx),
            None if quick.reason == Some(Reason::ReadFailed) => {
                this.git_click_unsettled(Reason::ReadFailed, cx)
            }
            // Nothing to run says why, as upstream's hint does.
            None => this.show_git_notice(reason.map(SharedString::from), cx),
        }))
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
