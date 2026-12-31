//! The thread panel's agents section: the thread's subagents in one group,
//! those at work above those that ended, with the agents that ran the thread
//! before.

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::server::ServerProvider;
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread::{Subagent, SubagentStatus};
use tern_thread_panel::agents::{AgentGroups, AgentRow, Fold, HeadingCount, SubagentsFold};
use tern_ui::Sends;
use tern_ui::hover_card::{HoverCard, hover_card_on_left};
use tern_ui::look::{Lucide, thread_panel_row};

use crate::card::{end_text, row};
use crate::text::t;

#[cfg(test)]
mod tests;

/// The most lines of a subagent's result, or of how far it is, that its hover
/// card shows.
const RESULT_LINES: usize = 6;

/// Draws the logo of the provider that a driver names, or a neutral mark, this many pixels
/// wide.
pub type ProviderMark = fn(Option<&str>, f32, &App) -> AnyElement;

/// The user opens this subagent beside its thread.
pub struct ShowSubagent(pub ThreadId);

/// The user has a subagent stopped, which this command does.
pub struct StopSubagent(pub Command);

/// What the section asks, of the thread it was drawn for.
pub struct Asks {
    fold: Sends<Fold>,
    show: Sends<ShowSubagent>,
    stop: Sends<StopSubagent>,
}

impl Asks {
    pub fn new(fold: Sends<Fold>, show: Sends<ShowSubagent>, stop: Sends<StopSubagent>) -> Self {
        Self { fold, show, stop }
    }
}

/// What the section shows of a thread.
pub struct Agents<'a> {
    pub groups: AgentGroups<'a>,
    /// The agents that ran the thread before the one that runs it now, each
    /// by its driver and its name.
    pub handoffs: Vec<(Option<&'a str>, SharedString)>,
    /// The server's providers, which name the agents' drivers.
    pub providers: &'a [ServerProvider],
    /// How much of the subagents' group shows.
    pub fold: &'a SubagentsFold,
    pub mark: ProviderMark,
}

/// The section, with the summary its heading carries: how many agents it
/// lists, or how many subagents run while it is folded. The summary is `None`
/// when the section shows without a heading. `None` with nothing to list.
pub fn section(
    agents: Agents<'_>,
    asks: &Asks,
    folded: bool,
    cx: &App,
) -> Option<(AnyElement, Option<String>)> {
    let Agents {
        groups,
        handoffs,
        providers,
        fold,
        mark,
    } = agents;
    if groups.total() + handoffs.len() == 0 {
        return None;
    }
    let summary = groups
        .heading(handoffs.len(), folded)
        .map(|count| match count {
            HeadingCount::Running(running) => (t(cx).agents_running)(running),
            HeadingCount::Listed(listed) => listed.to_string(),
        });
    let body = v_flex()
        .children(subagents_group(&groups, fold, providers, mark, asks, cx))
        .children(
            handoffs
                .into_iter()
                .map(|(driver, name)| agent_row(mark, driver, name, cx)),
        )
        .into_any_element();
    Some((body, summary))
}

/// The subagents under a row that counts them and opens and folds them.
fn subagents_group(
    groups: &AgentGroups<'_>,
    fold: &SubagentsFold,
    providers: &[ServerProvider],
    mark: ProviderMark,
    asks: &Asks,
    cx: &App,
) -> Option<AnyElement> {
    let total = groups.total();
    if total == 0 {
        return None;
    }
    let t = t(cx);
    let (failed, running) = (groups.failed_count(), groups.running_count());
    let working = groups.is_working();
    let open = fold.is_open(working);
    let shown = fold.visible_count(groups);
    let next = fold.next_count(groups);
    let theme = cx.theme();
    let (muted, hover) = (theme.muted_foreground, theme.accent);
    // Closer together than the row's parts, so all three fit beside its name.
    let counts = h_flex()
        .flex_none()
        .gap_2()
        .when(failed > 0, |counts| {
            counts.child(end_text((t.agents_failed)(failed).into(), theme.danger))
        })
        .when(running > 0, |counts| {
            counts.child(end_text((t.agents_running)(running).into(), theme.info))
        })
        .child(end_text(total.to_string().into(), muted));
    let label = row(Icon::new(Lucide::Bot), t.subagents, cx)
        .id("thread-panel-subagents")
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(counts)
        .child(
            Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size_3()
            .text_color(muted),
        )
        .on_click({
            let fold = asks.fold.clone();
            move |_, _, cx| fold.send(Fold::Toggle { working }, cx)
        });
    let now = Timestamp::now();
    let rows = groups
        .rows()
        .take(shown)
        .map(|agent| subagent_row(agent, providers, mark, asks, now, cx))
        .collect::<Vec<_>>();
    let show_more = (next > 0).then(|| {
        let label = SharedString::from((t.show_more_agents)(next));
        let fold = asks.fold.clone();
        row(Icon::new(IconName::Plus), label, cx)
            .id("thread-panel-show-more-agents")
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(move |_, _, cx| fold.send(Fold::ShowMore { shown }, cx))
    });
    Some(
        v_flex()
            .child(label)
            .child(v_flex().pl(px(10.)).children(rows).children(show_more))
            .into_any_element(),
    )
}

fn subagent_row(
    agent: &AgentRow<'_>,
    providers: &[ServerProvider],
    mark: ProviderMark,
    asks: &Asks,
    now: Timestamp,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let title = title(agent, cx);
    let status = (t.subagent_status)(agent.status());
    let elapsed = agent.elapsed(now).map(t.elapsed);
    let theme = cx.theme();
    let (danger, hover) = (theme.danger, theme.accent);
    let failed = agent.status() == SubagentStatus::Failed;
    let trailing = if failed {
        status.into()
    } else {
        elapsed.clone().unwrap_or_else(|| status.into())
    };
    // One at work stands out from those that ended, as on the sidebar.
    let trailing_color = if failed {
        danger
    } else if agent.status().is_active() {
        theme.info
    } else {
        theme.muted_foreground
    };
    let (child, show) = (agent.child.clone(), asks.show.clone());
    let id = ElementId::Name(format!("thread-panel-agent-{}", child.0).into());
    let stop = agent.stop_command().map(|command| {
        let stop = asks.stop.clone();
        stop_button("stop-subagent", cx).on_click(move |_, _, cx| {
            cx.stop_propagation();
            stop.send(StopSubagent(command.clone()), cx);
        })
    });
    let line = agent_row(mark, agent.driver(providers), title.clone(), cx)
        .id(id.clone())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(end_text(trailing.into(), trailing_color))
        .children(stop)
        .on_click(move |_, _, cx| show.send(ShowSubagent(child.clone()), cx));
    hover_card_on_left(
        line,
        id,
        |_| {
            let mut card = HoverCard::new(title).line(status);
            if let Some(elapsed) = elapsed {
                card = card.line(SharedString::from(elapsed));
            }
            if let Some(record) = agent.record {
                if let Some(model) = &record.model {
                    card = card.line(SharedString::from(model.clone()));
                }
                if let Some(detail) = record.result.as_ref().or(record.progress.as_ref()) {
                    card = card.section(
                        div()
                            .debug_selector(|| "subagent-result".into())
                            .line_clamp(RESULT_LINES)
                            .text_ellipsis()
                            // A line break at the end would take a line of
                            // the card, or add one to a card already full.
                            .child(SharedString::from(detail.trim_end().to_owned())),
                    );
                }
            }
            Some(card.into_any_element())
        },
        cx,
    )
    .into_any_element()
}

/// The button that stops a subagent, in its row and in its tab: the
/// composer's `look::stop_button` at a row's size. Its square is a little
/// larger for its circle than the composer's, or it would look like a dot.
pub(crate) fn stop_button(id: &'static str, cx: &App) -> Button {
    let label = t(cx).stop_subagent;
    let mark = div()
        .flex_none()
        .size(px(6.))
        .rounded(px(1.))
        .bg(cx.theme().red);
    Button::new(id)
        .danger()
        .accessibility_label(label)
        .tooltip(label)
        .size_5()
        .p_0()
        .rounded(ButtonRounded::Size(px(10.)))
        .child(mark)
}

/// A row that a provider's logo leads, at the 16px of the panel's icons, so
/// it lines up with the rows an icon leads.
fn agent_row(mark: ProviderMark, driver: Option<&str>, label: impl IntoElement, cx: &App) -> Div {
    let mark = h_flex()
        .flex_none()
        .size_4()
        .justify_center()
        .child(mark(driver, 16., cx))
        .into_any_element();
    thread_panel_row(mark, label, cx)
}

/// What `agent` is called, or that it is a subagent when it has no name.
fn title(agent: &AgentRow<'_>, cx: &App) -> SharedString {
    agent
        .title()
        .map_or_else(|| t(cx).subagent.into(), |title| title.to_owned().into())
}

/// What a subagent's tab says of it, as its row in the section does.
pub struct Summary {
    pub title: SharedString,
    /// Its status, none for one the thread on screen does not list.
    pub status: Option<&'static str>,
    pub failed: bool,
    /// The driver whose logo marks it.
    pub driver: Option<String>,
    /// The command that stops it, while it runs and can be stopped.
    pub stop: Option<Command>,
}

/// What the section says of `child`, a subagent of `parent`, from the
/// projection's `records` and the `shells` the shell lists. One it no longer
/// lists, such as one deleted, keeps the title the shell gives it.
pub fn summary(
    parent: Option<&ThreadId>,
    child: &ThreadId,
    records: &[Subagent],
    shells: &[ThreadShell],
    providers: &[ServerProvider],
    cx: &App,
) -> Summary {
    let groups = parent.map_or_else(AgentGroups::default, |parent| {
        AgentGroups::collect(parent, records, shells)
    });
    let listed = groups.rows().find(|row| row.child == child);
    let unlisted = AgentRow {
        child,
        shell: shells.iter().find(|row| &row.id == child),
        record: None,
    };
    let row = listed.unwrap_or(&unlisted);
    Summary {
        title: title(row, cx),
        status: listed.map(|row| (t(cx).subagent_status)(row.status())),
        failed: listed.is_some_and(|row| row.status() == SubagentStatus::Failed),
        driver: row.driver(providers).map(str::to_owned),
        stop: listed.and_then(AgentRow::stop_command),
    }
}
