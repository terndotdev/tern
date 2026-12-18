//! The Source Control tab: the stashes of the thread's folder, with the
//! controls to stash the working changes and to act on each stash.
//!
//! The view that holds the tab, the workspace, reaches it through [`Host`]:
//! what the tab reads of it and what it asks of it. Running the local `git`
//! stays with the host.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::Ago;
use tern_git::stash::{self, Action, Blocked, Done, Failure, Op, Stash};
use tern_ui::look::SkeletonShape::{Line, Pill};
use tern_ui::look::{self, Lucide};

use crate::stash as git_stash;
use crate::text::t;

/// What the tab shows of the host's stashes.
pub struct Tab<'a> {
    /// Where the host stands to run stash commands on the thread's folder.
    pub context: stash::Context<'a>,
    /// The folder the list is of.
    pub folder: Option<&'a str>,
    /// The list once read, or why it could not be.
    pub list: Option<&'a Result<Vec<Stash>, String>>,
    /// Whether the list is being read.
    pub reading: bool,
    /// The command running on the stashes.
    pub running: Option<&'a Op>,
    /// How the last command ended, in the folder it ran in.
    pub report: Option<&'a (String, Op, Result<Done, Failure>)>,
}

/// What the workspace gives the tab and what the tab asks of it.
pub trait Host: Sized + 'static {
    /// The stashes as the tab shows them now.
    fn stash_tab(&self, cx: &App) -> Tab<'_>;
    /// The stash whose changes the Changes tab shows, if it shows one.
    fn shown_stash(&self, cx: &App) -> Option<String>;
    /// Asks for a message and whether to take the untracked files, then
    /// stashes the working changes.
    fn stash_changes(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Forgets how the last command ended and reads the stashes and the
    /// folder's state again.
    fn reload_stashes(&mut self, cx: &mut Context<Self>);
    /// Shows the changes of `picked` in the Changes tab.
    fn open_stash(&mut self, picked: &Stash, cx: &mut Context<Self>);
    /// Runs `action` on `picked`, asking first where it cannot be undone.
    fn act_on_stash(
        &mut self,
        action: Action,
        picked: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// Asks where the `git` CLI is, as the settings do.
    fn choose_git_cli(cx: &mut App);
}

fn stash_rows_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("stashes-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .p_1()
        .gap_0p5()
        .children([0.61, 0.49, 0.73].map(|width| {
            v_flex()
                .min_h(px(52.))
                .justify_center()
                .px_2()
                .gap_1p5()
                .child(look::skeleton(Line, cx).w(relative(width)).h_3p5())
                .child(
                    h_flex()
                        .gap_2()
                        .child(look::skeleton(Pill, cx).w_12().h_2p5())
                        .child(look::skeleton(Line, cx).w_16().h_2p5())
                        .child(look::skeleton(Line, cx).w_9().h_2p5()),
                )
        }))
}

/// What the Source Control tab shows: its stashes, with the controls to
/// stash the working changes and to act on each.
pub fn render<H: Host>(host: &H, cx: &mut Context<H>) -> AnyElement {
    let t = t(cx);
    let tab = host.stash_tab(cx);
    let context = tab.context;
    let blocked = context.entries_blocked();
    let push_blocked = context.push_blocked();
    let running = tab.running;
    let list = tab.list.and_then(|list| list.as_ref().ok());
    let count = list.map(Vec::len);
    let push_tooltip = match push_blocked {
        Some(reason) if reason != Blocked::Busy => {
            format!(
                "{}: {}",
                t.stash_changes,
                git_stash::blocked_text(reason, cx)
            )
        }
        _ => t.stash_changes.to_owned(),
    };
    let header = look::panel_header(cx)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .children(count.map(|count| (t.stash_count)(count as u64))),
        )
        .child(
            look::icon_button("stash-changes", Lucide::Archive, push_tooltip)
                .loading(matches!(running, Some(Op::Push { .. })))
                .disabled(push_blocked.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.stash_changes(window, cx))),
        )
        .child(
            look::icon_button("refresh-stashes", Lucide::RefreshCw, t.refresh_stashes)
                .loading(tab.list.is_some() && tab.reading)
                .disabled(blocked.is_some_and(|reason| reason != Blocked::Busy))
                .on_click(cx.listener(|this, _, _, cx| this.reload_stashes(cx))),
        );
    let body = match blocked {
        _ if tab.folder.is_none() && blocked != Some(Blocked::Remote) => {
            look::empty_state(Lucide::Archive, t.stash_no_thread, None, cx).into_any_element()
        }
        Some(Blocked::Remote) => look::empty_state(
            Lucide::Archive,
            t.stash_remote,
            Some(t.stash_remote_hint.into()),
            cx,
        )
        .into_any_element(),
        Some(Blocked::NoGit) => look::empty_state(Lucide::Archive, t.git_cli_none, None, cx)
            .child(
                Button::new("choose-git")
                    .outline()
                    .small()
                    .label(t.choose_path_ellipsis)
                    .on_click(|_, _, cx| H::choose_git_cli(cx)),
            )
            .into_any_element(),
        Some(Blocked::NotRepo) if context.status.is_some() => {
            look::empty_state(Lucide::Archive, t.stash_not_repo, None, cx).into_any_element()
        }
        _ => match tab.list {
            None => stash_rows_skeleton(t.loading_stashes, cx).into_any_element(),
            Some(Err(error)) => div()
                .p_3()
                .text_sm()
                .text_color(cx.theme().danger)
                .child((t.could_not_read_stashes)(error))
                .into_any_element(),
            Some(Ok(list)) if list.is_empty() => look::empty_state(
                Lucide::Archive,
                t.no_stashes,
                Some(t.no_stashes_hint.into()),
                cx,
            )
            .into_any_element(),
            Some(Ok(list)) => render_stash_list(host, list, tab.running, blocked, cx),
        },
    };
    v_flex()
        .size_full()
        .child(header)
        .children(render_stash_report(&tab, cx))
        .child(div().flex_1().min_h_0().child(body))
        .into_any_element()
}

/// The line saying how the last command in this folder ended.
fn render_stash_report(tab: &Tab<'_>, cx: &App) -> Option<AnyElement> {
    let (folder, op, result) = tab.report?;
    if tab.folder != Some(folder.as_str()) {
        return None;
    }
    let theme = cx.theme();
    let (text, color) = git_stash::report(op, result, cx);
    Some(
        div()
            .flex_none()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(color)
            .child(text)
            .into_any_element(),
    )
}

fn render_stash_list<H: Host>(
    host: &H,
    list: &[Stash],
    running: Option<&Op>,
    blocked: Option<Blocked>,
    cx: &mut Context<H>,
) -> AnyElement {
    let shown = host.shown_stash(cx);
    let running = match running {
        Some(Op::Entry(action, oid)) => Some((*action, oid.clone())),
        _ => None,
    };
    let now = Timestamp::now();
    let rows = list.iter().enumerate().map(|(index, entry)| {
        let selected = shown.as_deref() == Some(entry.oid.as_str());
        let busy = running
            .as_ref()
            .filter(|(_, oid)| *oid == entry.oid)
            .map(|(action, _)| *action);
        render_stash_row(index, entry, selected, busy, blocked.is_some(), now, cx)
    });
    v_flex()
        .id("stashes")
        .size_full()
        .overflow_y_scroll()
        .p_1()
        .gap_0p5()
        .children(rows)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_stash_row<H: Host>(
    index: usize,
    entry: &Stash,
    selected: bool,
    busy: Option<Action>,
    disabled: bool,
    now: Timestamp,
    cx: &mut Context<H>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let group = SharedString::from(format!("stash-row-{index}"));
    let title = git_stash::title(entry, cx);
    let mut meta = vec![entry.name()];
    meta.extend(entry.branch.clone());
    meta.extend(entry.created.map(|at| (t.ago)(Ago::between(at, now))));
    let action = |action: Action, icon: Lucide, tooltip: &'static str| {
        let picked = entry.clone();
        look::row_icon_button(
            SharedString::from(format!("stash-{index}-{action:?}")),
            icon,
            tooltip,
        )
        .loading(busy == Some(action))
        .disabled(disabled)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.act_on_stash(action, &picked, window, cx);
        }))
    };
    let actions = h_flex()
        .flex_none()
        .gap_0p5()
        // The buttons keep their room and show while the pointer is on
        // the row, or while one of them runs.
        .when(busy.is_none(), |this| {
            this.invisible()
                .group_hover(group.clone(), |style| style.visible())
        })
        .child(action(
            Action::Apply,
            Lucide::ArrowDownToLine,
            t.stash_apply,
        ))
        .child(action(Action::Pop, Lucide::ArchiveRestore, t.stash_pop))
        .child(action(Action::Drop, Lucide::Trash, t.stash_drop));
    let (click, menu) = (entry.clone(), entry.clone());
    let workspace = cx.weak_entity();
    h_flex()
        .id(SharedString::from(format!("stash-{index}")))
        .group(group)
        .w_full()
        .gap_2()
        // 8px and 6px in, the border's 1px included.
        .px(px(7.))
        .py(px(5.))
        .cursor_pointer()
        .map(|this| look::picked(this, selected, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().truncate().child(title))
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .children(meta.into_iter().enumerate().map(|(index, part)| {
                            div()
                                .when(index == 0, |this| {
                                    this.flex_none()
                                        .font_family(cx.theme().mono_font_family.clone())
                                })
                                .when(index > 0, |this| this.min_w_0().truncate())
                                .child(part)
                        })),
                ),
        )
        .child(actions)
        .on_click(cx.listener(move |this, _, _, cx| this.open_stash(&click, cx)))
        .context_menu(move |popup, _, cx| {
            let t = crate::text::t(cx);
            let item = |label: &'static str, run: Option<Action>| {
                let (workspace, picked) = (workspace.clone(), menu.clone());
                PopupMenuItem::new(label)
                    .disabled(run.is_some() && disabled)
                    .on_click(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| match run {
                            Some(action) => this.act_on_stash(action, &picked, window, cx),
                            None => this.open_stash(&picked, cx),
                        });
                    })
            };
            popup
                .item(item(t.stash_show_changes, None))
                .separator()
                .item(item(t.stash_apply, Some(Action::Apply)))
                .item(item(t.stash_pop, Some(Action::Pop)))
                .item(item(t.stash_drop_ellipsis, Some(Action::Drop)))
        })
        .into_any_element()
}
