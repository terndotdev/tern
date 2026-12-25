//! A thread's hover card, as upstream's `SidebarThreadTooltip`: the title,
//! then the project, the machine, the branch and worktree, the agent and
//! the model, the terminals at work and the latest failure, and under a
//! divider the pull requests. `tern_sidebar::hover_card` decides what it
//! lists. The sidebar's rows show it.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::pull_request::{PullRequestState, ThreadPullRequestLink};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::hover_card::{self as facts, Checkout, Failure};
use tern_ui::hover_card::{HoverCard, line};

use crate::card::{Badge, project_badge_sized};
use crate::text::t;

/// What a thread's card shows beyond the thread, read when it opens.
pub struct ThreadHover<'a> {
    pub thread: &'a ThreadShell,
    pub project: Option<&'a ProjectShell>,
    /// Whether that is the No project, whose threads have a plain folder
    /// each and no worktree.
    pub no_project: bool,
    /// The name of the machine the thread runs on.
    pub machine: Option<String>,
    pub checkout: Checkout<'a>,
    /// The agent and model details, when the server lists the agent.
    pub agent: Option<AgentModel>,
    /// The agents that ran it before, by name.
    pub handed_off_from: Vec<String>,
    /// How many of its terminals run a process.
    pub terminals: usize,
}

pub struct AgentModel {
    pub mark: AnyElement,
    pub model: String,
    /// The agent's instance when another instance shares its driver.
    pub instance: Option<String>,
    /// The localized label for the thread's explicitly selected effort.
    pub effort: Option<String>,
}

fn model_details(instance: Option<String>, effort: Option<String>) -> Option<String> {
    match (instance, effort) {
        (Some(instance), Some(effort)) => Some(format!("{instance}, {effort}")),
        (instance, effort) => instance.or(effort),
    }
}

/// The label for the actual checkout, or labeled context when only the
/// recorded branch is available.
pub fn branch_label(
    thread: &ThreadShell,
    checkout: Checkout<'_>,
    cx: &App,
) -> Option<SharedString> {
    let text = t(cx);
    let has_branch_context = thread.worktree_path.is_some() || thread.branch.is_some();
    Some(match checkout {
        Checkout::Branch(branch) => branch.to_owned().into(),
        Checkout::Detached => text.branch_detached.into(),
        Checkout::Reading if has_branch_context => text.branch_checking.into(),
        Checkout::Unavailable if has_branch_context => text.branch_unavailable.into(),
        Checkout::RecordedOnly => (text.branch_recorded)(thread.branch.as_deref()?).into(),
        _ => return None,
    })
}

/// The thread's recorded branch when it differs from the checkout.
pub fn branch_context(thread: &ThreadShell, checkout: Checkout<'_>, cx: &App) -> Option<String> {
    let recorded = checkout.mismatch(thread)?;
    let text = t(cx);
    Some(if thread.worktree_path.is_some() {
        (text.branch_recorded)(recorded)
    } else {
        (text.branch_expected)(recorded)
    })
}

/// The card of a thread.
pub fn thread_hover_card(hover: ThreadHover<'_>, cx: &App) -> HoverCard {
    let ThreadHover {
        thread,
        project,
        no_project,
        machine,
        checkout,
        agent,
        handed_off_from,
        terminals,
    } = hover;
    let theme = cx.theme();
    let text = t(cx);
    let muted = theme.muted_foreground;
    let icon = |path: &'static str| Icon::empty().path(path).text_color(muted);
    let mut card = HoverCard::new(thread.title.clone());
    if let Some(project) = project {
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(project_badge_sized(Badge::of(project, no_project), 14., cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground.opacity(0.75))
                        .child(project.title.clone()),
                ),
        );
    }
    if let Some(machine) = machine.filter(|machine| !machine.is_empty()) {
        card = card.line(line(icon("icons/laptop.svg"), machine, cx));
    }
    if let Some(branch) = branch_label(thread, checkout, cx) {
        card = card.line(line(icon("icons/git-branch.svg"), branch, cx));
    }
    if let Some(recorded) = branch_context(thread, checkout, cx) {
        card = card.line(line(
            Icon::empty()
                .path("icons/circle-alert.svg")
                .text_color(theme.warning),
            recorded,
            cx,
        ));
    }
    if let Some(worktree) = thread
        .worktree_path
        .as_deref()
        .and_then(facts::worktree_name)
    {
        let folder = if no_project {
            "icons/folder.svg"
        } else {
            "icons/folder-git-2.svg"
        };
        card = card.line(line(icon(folder), worktree.to_owned(), cx));
    }
    if let Some(AgentModel {
        mark,
        model,
        instance,
        effort,
    }) = agent
    {
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(div().flex_none().opacity(0.6).child(mark))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.foreground.opacity(0.75))
                                .child(model),
                        )
                        .children(model_details(instance, effort).map(|details| {
                            div()
                                .flex_none()
                                .max_w_full()
                                .pl_2()
                                .truncate()
                                .text_color(muted)
                                .child(details)
                        })),
                ),
        );
    }
    if !handed_off_from.is_empty() {
        card = card.line(line(
            icon("icons/arrow-right-left.svg"),
            (text.hover_handed_off_from)(&handed_off_from.join(", ")),
            cx,
        ));
    }
    if terminals > 0 {
        card = card.line(line(
            Icon::empty()
                .path("icons/terminal.svg")
                .text_color(theme.cyan),
            (text.hover_terminals)(terminals),
            cx,
        ));
    }
    if let Some(failure) = facts::failure(thread) {
        let (color, words) = match failure {
            Failure::UsageLimit => (theme.warning, text.hover_usage_limit),
            Failure::Error => (theme.danger, text.hover_error),
        };
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .text_color(color)
                .child(
                    Icon::empty()
                        .path("icons/circle-alert.svg")
                        .size_3()
                        .flex_none()
                        .text_color(color),
                )
                .child(div().min_w_0().truncate().child(words)),
        );
    }
    let list = facts::pull_requests(&thread.pull_requests);
    if !list.shown.is_empty() {
        card = card.section(
            v_flex()
                .min_w_0()
                .gap_1()
                .children(list.shown.iter().map(|link| pull_request_line(link, cx)))
                .when(list.more > 0, |this| {
                    this.child(
                        div()
                            .px_1()
                            .pt_1()
                            .text_color(muted)
                            .child((text.hover_more)(list.more)),
                    )
                }),
        );
    }
    card
}

/// A pull request's line: its state's icon, its number and its title.
fn pull_request_line(link: &ThreadPullRequestLink, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (path, color) = match &link.snapshot {
        None => ("icons/git-pull-request.svg", theme.muted_foreground),
        Some(snapshot) => match snapshot.state {
            PullRequestState::Merged => ("icons/git-merge.svg", theme.magenta),
            PullRequestState::Closed => ("icons/git-pull-request-closed.svg", theme.danger),
            PullRequestState::Open | PullRequestState::Unknown if snapshot.is_draft => {
                ("icons/git-pull-request-draft.svg", theme.muted_foreground)
            }
            PullRequestState::Open | PullRequestState::Unknown => {
                ("icons/git-pull-request.svg", theme.success)
            }
        },
    };
    let title = link.snapshot.as_ref().map_or_else(
        || link.repository.clone(),
        |snapshot| snapshot.title.clone(),
    );
    h_flex()
        .min_w_0()
        .gap_2()
        .child(
            Icon::empty()
                .path(path)
                .size_3()
                .flex_none()
                .text_color(color),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme.mono_font_family.clone())
                .child(format!("#{}", link.number)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.foreground.opacity(0.75))
                .child(title),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::model_details;

    #[test]
    fn the_model_line_details_include_only_what_is_set() {
        assert_eq!(model_details(None, None), None);
        assert_eq!(
            model_details(None, Some("High".into())).as_deref(),
            Some("High")
        );
        assert_eq!(
            model_details(Some("Work".into()), None).as_deref(),
            Some("Work")
        );
        assert_eq!(
            model_details(Some("Work".into()), Some("높음".into())).as_deref(),
            Some("Work, 높음"),
        );
    }
}
