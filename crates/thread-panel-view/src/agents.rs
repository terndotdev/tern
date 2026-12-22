//! The thread panel's agents section: the thread's subagents, those at work
//! and those that ended, with the agents that ran the thread before.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::server::ServerProvider;
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread::{Subagent, SubagentStatus};
use tern_thread_panel::agents::{AgentGroups, AgentRow, PreviousAgents};
use tern_ui::hover_card::{HoverCard, hover_card_on_left};
use tern_ui::look::{Lucide, thread_panel_row};

use crate::card::{end_text, row};
use crate::text::t;

/// What the agents section and a subagent's tab ask of the app.
pub trait Host: Sized + 'static {
    /// The logo of the provider `driver` names, or a neutral mark, `size`
    /// pixels wide.
    fn provider_mark(driver: Option<&str>, size: f32, cx: &App) -> AnyElement;

    /// How much of the subagents that ended shows.
    fn previous_agents(&mut self) -> &mut PreviousAgents;

    /// Opens the subagent `child` beside its thread.
    fn show_subagent(&mut self, child: ThreadId, window: &mut Window, cx: &mut Context<Self>);

    /// Sends `command`, which stops a subagent.
    fn stop_subagent(&mut self, command: Command, cx: &mut Context<Self>);
}

/// What the section shows of a thread.
pub struct Agents<'a> {
    pub groups: AgentGroups<'a>,
    /// The agents that ran the thread before the one that runs it now, each
    /// by its driver and its name.
    pub handoffs: Vec<(Option<&'a str>, SharedString)>,
    /// The server's providers, which name the agents' drivers.
    pub providers: &'a [ServerProvider],
    /// How much of the subagents that ended shows.
    pub previous: &'a PreviousAgents,
}

/// The section, with the summary its heading carries: how many subagents
/// run, else how many agents it lists. The summary is `None` when the
/// section shows without a heading. `None` with nothing to list.
pub fn section<H: Host>(
    agents: Agents<'_>,
    folded: bool,
    cx: &Context<H>,
) -> Option<(AnyElement, Option<String>)> {
    let Agents {
        groups,
        handoffs,
        providers,
        previous,
    } = agents;
    let total = groups.active.len() + groups.previous.len() + handoffs.len();
    if total == 0 {
        return None;
    }
    let running = groups
        .active
        .iter()
        .filter(|row| row.status() == SubagentStatus::Running)
        .count();
    let heading = groups.show_heading(!handoffs.is_empty(), folded);
    let summary = heading.then(|| match running {
        0 => total.to_string(),
        _ => (t(cx).agents_running)(running),
    });
    let now = Timestamp::now();
    let active = groups
        .active
        .iter()
        .map(|agent| subagent_row(agent, providers, now, cx))
        .collect::<Vec<_>>();
    let previous = previous_rows(&groups, previous, providers, now, cx);
    let body = v_flex()
        .children(active)
        .children(previous)
        .children(
            handoffs
                .into_iter()
                .map(|(driver, name)| agent_row::<H>(driver, name, cx)),
        )
        .into_any_element();
    Some((body, summary))
}

/// The subagents that ended, under a row that opens and folds them.
fn previous_rows<H: Host>(
    groups: &AgentGroups<'_>,
    previous: &PreviousAgents,
    providers: &[ServerProvider],
    now: Timestamp,
    cx: &Context<H>,
) -> Option<AnyElement> {
    let total = groups.previous.len();
    if total == 0 {
        return None;
    }
    let t = t(cx);
    let failed = groups.failed_count();
    let expanded = previous.is_expanded();
    let shown = previous.visible_count(total);
    let next = previous.next_count(total);
    let theme = cx.theme();
    let (muted, danger, hover) = (theme.muted_foreground, theme.danger, theme.accent);
    let label = row(Icon::new(Lucide::Bot), t.previous_agents, cx)
        .id("thread-panel-previous-agents")
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when(failed > 0, |row| {
            row.child(end_text((t.agents_failed)(failed).into(), danger))
        })
        .when(!expanded, |row| {
            row.child(end_text(total.to_string().into(), muted))
        })
        .child(
            Icon::new(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size_3()
            .text_color(muted),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.previous_agents().toggle();
            cx.notify();
        }));
    let rows = groups
        .previous
        .iter()
        .take(shown)
        .map(|agent| subagent_row(agent, providers, now, cx))
        .collect::<Vec<_>>();
    let show_more = (next > 0).then(|| {
        let label = SharedString::from((t.show_more_agents)(next));
        row(Icon::new(IconName::Plus), label, cx)
            .id("thread-panel-show-more-agents")
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.previous_agents().show_more();
                cx.notify();
            }))
    });
    Some(
        v_flex()
            .child(label)
            .child(v_flex().pl(px(10.)).children(rows).children(show_more))
            .into_any_element(),
    )
}

fn subagent_row<H: Host>(
    agent: &AgentRow<'_>,
    providers: &[ServerProvider],
    now: Timestamp,
    cx: &Context<H>,
) -> AnyElement {
    let t = t(cx);
    let title = title(agent, cx);
    let status = (t.subagent_status)(agent.status());
    let elapsed = agent.elapsed(now).map(t.elapsed);
    let theme = cx.theme();
    let (muted, danger, hover) = (theme.muted_foreground, theme.danger, theme.accent);
    let failed = agent.status() == SubagentStatus::Failed;
    let trailing = if failed {
        status.into()
    } else {
        elapsed.clone().unwrap_or_else(|| status.into())
    };
    let child = agent.child.clone();
    let id = ElementId::Name(format!("thread-panel-agent-{}", child.0).into());
    let stop = agent.stop_command().map(|command| {
        Button::new("stop-subagent")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::Square).size_3().text_color(danger))
            .tooltip(t.stop_subagent)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.stop_subagent(command.clone(), cx);
            }))
    });
    let line = agent_row::<H>(agent.driver(providers), title.clone(), cx)
        .id(id.clone())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(end_text(
            trailing.into(),
            if failed { danger } else { muted },
        ))
        .children(stop)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.show_subagent(child.clone(), window, cx);
        }));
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
                            .line_clamp(6)
                            .child(SharedString::from(detail.clone())),
                    );
                }
            }
            Some(card.into_any_element())
        },
        cx,
    )
    .into_any_element()
}

/// A row that a provider's logo leads, at the 16px of the panel's icons, so
/// it lines up with the rows an icon leads.
fn agent_row<H: Host>(driver: Option<&str>, label: impl IntoElement, cx: &App) -> Div {
    let mark = h_flex()
        .flex_none()
        .size_4()
        .justify_center()
        .child(H::provider_mark(driver, 16., cx))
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
    let listed = groups
        .active
        .iter()
        .chain(&groups.previous)
        .find(|row| row.child == child);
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
