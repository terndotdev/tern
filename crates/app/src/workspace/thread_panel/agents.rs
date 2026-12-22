//! The subagent rows in the thread panel, with the thread's provider handoffs.

use std::collections::HashMap;

use tern_protocol::server::ServerProvider;
use tern_protocol::shell::{RelationshipToParent, ShellThreadStatus};
use tern_protocol::thread::{Subagent, SubagentOrigin, SubagentStatus};
use tern_core::timestamps::Elapsed;
use tern_ui::hover_card::{HoverCard, hover_card_on_left};

use super::*;

const INITIAL_COUNT: usize = 6;
const PAGE_COUNT: usize = 12;

pub(in crate::workspace) struct PreviousAgents {
    expanded: bool,
    visible: usize,
}

impl Default for PreviousAgents {
    fn default() -> Self {
        Self {
            expanded: false,
            visible: INITIAL_COUNT,
        }
    }
}

impl PreviousAgents {
    fn visible_count(&self, total: usize) -> usize {
        if self.expanded {
            self.visible.min(total)
        } else {
            0
        }
    }

    fn next_count(&self, total: usize) -> usize {
        if self.expanded {
            total.saturating_sub(self.visible).min(PAGE_COUNT)
        } else {
            0
        }
    }

    fn show_more(&mut self) {
        self.visible = self.visible.saturating_add(PAGE_COUNT);
    }
}

struct AgentRow<'a> {
    child: &'a ThreadId,
    shell: Option<&'a ThreadShell>,
    record: Option<&'a Subagent>,
}

impl AgentRow<'_> {
    fn status(&self) -> SubagentStatus {
        if let Some(activity) = self.shell.and_then(|row| row.activity_run_status) {
            return shell_status(activity);
        }
        match (self.record, self.shell) {
            (Some(record), Some(shell))
                if !record.status.is_active() && shell.latest_run_id.is_some() =>
            {
                shell_status(shell.status)
            }
            (Some(record), _) => record.status,
            (None, Some(shell)) => shell_status(shell.status),
            (None, None) => SubagentStatus::Unknown,
        }
    }

    /// The driver that runs the subagent, whose logo marks its row, as
    /// upstream's lineage rows pick it: the driver of the provider instance
    /// that runs it, else the one its record names.
    fn driver<'b>(&'b self, providers: &'b [ServerProvider]) -> Option<&'b str> {
        let record = self.record;
        // An app-owned child runs as its own thread, on the model it picked.
        let picked = self
            .shell
            .filter(|_| record.is_some_and(|record| record.origin == SubagentOrigin::AppOwned))
            .and_then(|shell| shell.model_selection.0.get("instanceId")?.as_str());
        let instance = picked
            .or_else(|| record?.provider_instance_id.as_deref())
            .or_else(|| tern_providers_interface::instances::instance(self.shell?));
        instance
            .and_then(|id| {
                tern_providers_interface::instances::listed(id, providers)?
                    .driver
                    .as_deref()
            })
            .or_else(|| record.map(|record| record.driver.as_str()))
    }

    fn title(&self, locale: Locale) -> SharedString {
        let title = self
            .shell
            .map(|child| child.title.as_str())
            .or_else(|| self.record.and_then(|record| record.title.as_deref()))
            .unwrap_or_default()
            .trim();
        let title = match title.split_once(':') {
            Some((prefix, title)) if prefix.eq_ignore_ascii_case("subagent") => title.trim(),
            _ => title,
        };
        if title.is_empty() {
            localized(locale, "Subagent", "서브에이전트").into()
        } else {
            title.to_owned().into()
        }
    }

    fn created_at(&self) -> Option<jiff::Timestamp> {
        self.shell
            .and_then(|shell| shell.created_at.parse().ok())
            .or_else(|| self.record?.started_at.as_deref()?.parse().ok())
    }

    fn elapsed(&self, now: jiff::Timestamp) -> Option<Elapsed> {
        let active = self.status().is_active();
        let shell_activity = self.shell.and_then(|shell| {
            shell
                .activity_run_started_at
                .as_deref()
                .or(shell.latest_run_started_at.as_deref())
        });
        let began = if self.record.is_none_or(|agent| !agent.status.is_active()) && active {
            shell_activity.or_else(|| self.record?.started_at.as_deref())
        } else {
            self.record
                .and_then(|agent| agent.started_at.as_deref())
                .or(shell_activity)
        };
        let start = began?.parse().ok()?;
        let end = if active {
            now
        } else {
            self.record
                .and_then(|agent| agent.completed_at.as_deref())
                .or_else(|| self.shell?.latest_run_completed_at.as_deref())?
                .parse()
                .ok()?
        };
        Some(Elapsed::between(start, end))
    }

    fn stop_command(&self) -> Option<Command> {
        let record = self.record?;
        if !self.status().is_active() || record.started_at.is_none() {
            return None;
        }
        match record.origin {
            SubagentOrigin::AppOwned => {
                Some(tern_core::command::stop_thread(self.child.clone()))
            }
            SubagentOrigin::ProviderNative
                if record.status.is_active()
                    && record.driver == "claudeAgent"
                    && record.native_task_ref.as_ref().is_some_and(|task| {
                        task.strength == "strong"
                            && task.native_id.as_deref().is_some_and(|id| !id.is_empty())
                    }) =>
            {
                Some(Command::SubagentStop {
                    command_id: tern_core::command::new_id(),
                    thread_id: record.thread_id.clone(),
                    run_id: record.run_id.clone()?,
                    subagent_id: record.id.clone(),
                })
            }
            _ => None,
        }
    }
}

fn shell_status(status: ShellThreadStatus) -> SubagentStatus {
    match status {
        ShellThreadStatus::Idle => SubagentStatus::Idle,
        ShellThreadStatus::Queued | ShellThreadStatus::Starting | ShellThreadStatus::Preparing => {
            SubagentStatus::Pending
        }
        ShellThreadStatus::Running => SubagentStatus::Running,
        ShellThreadStatus::Waiting => SubagentStatus::Waiting,
        ShellThreadStatus::Completed => SubagentStatus::Completed,
        ShellThreadStatus::Failed => SubagentStatus::Failed,
        ShellThreadStatus::Cancelled => SubagentStatus::Cancelled,
        ShellThreadStatus::Interrupted | ShellThreadStatus::RolledBack => {
            SubagentStatus::Interrupted
        }
        ShellThreadStatus::Unknown => SubagentStatus::Unknown,
    }
}

#[derive(Default)]
struct AgentGroups<'a> {
    active: Vec<AgentRow<'a>>,
    previous: Vec<AgentRow<'a>>,
}

impl<'a> AgentGroups<'a> {
    fn collect(parent: &ThreadId, projected: &'a [Subagent], shells: &'a [ThreadShell]) -> Self {
        let projected = projected.iter().filter_map(|agent| {
            let child = agent.child_thread_id.as_ref()?;
            (&agent.thread_id == parent && child != parent).then_some((child, agent))
        });
        let mut children: HashMap<_, _> = HashMap::new();
        for (child, agent) in projected {
            let row = children.entry(child).or_insert_with(|| AgentRow {
                child,
                shell: None,
                record: None,
            });
            if row
                .record
                .is_none_or(|old| (&agent.updated_at, &agent.id.0) > (&old.updated_at, &old.id.0))
            {
                row.record = Some(agent);
            }
        }
        for shell in shells {
            if shell.deleted_at.is_some() || shell.lineage.side_chat == Some(true) {
                children.remove(&shell.id);
            } else if let Some(row) = children.get_mut(&shell.id) {
                row.shell = Some(shell);
            } else if &shell.id != parent
                && shell.lineage.parent_thread_id.as_ref() == Some(parent)
                && shell.lineage.relationship_to_parent == Some(RelationshipToParent::Subagent)
            {
                children.insert(
                    &shell.id,
                    AgentRow {
                        child: &shell.id,
                        shell: Some(shell),
                        record: None,
                    },
                );
            }
        }
        let mut rows: Vec<_> = children.into_values().collect();
        rows.sort_by_cached_key(|row| (std::cmp::Reverse(row.created_at()), row.child));
        let (active, previous) = rows
            .into_iter()
            .partition(|row| row.status().is_active() || row.status() == SubagentStatus::Unknown);
        Self { active, previous }
    }

    fn failed_count(&self) -> usize {
        self.previous
            .iter()
            .filter(|row| row.status() == SubagentStatus::Failed)
            .count()
    }

    fn show_heading(&self, has_handoffs: bool, folded: bool) -> bool {
        // Keep the heading when folded so the user can reopen the section.
        folded || has_handoffs || !self.active.is_empty()
    }
}

/// What a subagent's tab says of it, as its row in the Agents section does.
pub(in crate::workspace) struct SubagentSummary {
    pub(in crate::workspace) title: SharedString,
    /// Its status, none for one the thread on screen does not list.
    pub(in crate::workspace) status: Option<&'static str>,
    pub(in crate::workspace) failed: bool,
    /// The driver whose logo marks it.
    pub(in crate::workspace) driver: Option<String>,
    /// The command that stops it, while it runs and can be stopped.
    pub(in crate::workspace) stop: Option<Command>,
}

impl Workspace {
    /// What the Agents section says of `child`, a subagent of the thread on
    /// screen. One it no longer lists, such as one deleted, keeps the title
    /// the shell gives it.
    pub(in crate::workspace) fn subagent_summary(
        &self,
        child: &ThreadId,
        cx: &App,
    ) -> SubagentSummary {
        let shells = &self.shell().threads;
        let groups = match (&self.draft, &self.selected) {
            (None, Some(parent)) => {
                AgentGroups::collect(parent, self.thread_view.read(cx).subagents(), shells)
            }
            _ => AgentGroups::default(),
        };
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
        let status = listed.map(|row| status_label(row.status(), self.locale));
        SubagentSummary {
            title: row.title(self.locale),
            status,
            failed: listed.is_some_and(|row| row.status() == SubagentStatus::Failed),
            driver: row.driver(self.agent_providers()).map(str::to_owned),
            stop: listed.and_then(AgentRow::stop_command),
        }
    }

    pub(in crate::workspace) fn thread_panel_agent_clock(&self, cx: &App) -> bool {
        self.thread_panel_shows()
            && self.draft.is_none()
            && prefs::get(cx).thread_sections.is_visible(Section::Agents)
            && !prefs::get(cx).thread_sections.is_folded(Section::Agents)
            && self
                .thread_view
                .read(cx)
                .subagents()
                .iter()
                .any(|agent| agent.child_thread_id.is_some() && agent.status.is_active())
    }

    pub(super) fn render_agents_section(
        &self,
        folded: bool,
        cx: &Context<Self>,
    ) -> Option<(AnyElement, Option<String>)> {
        self.draft.is_none().then_some(())?;
        let parent = self.selected.as_ref()?;
        let view = self.thread_view.read(cx);
        let groups = AgentGroups::collect(parent, view.subagents(), &self.shell().threads);
        let providers = self.agent_providers();
        let handoffs = self.selected_thread().map_or_else(Vec::new, |thread| {
            tern_sidebar::hover_card::handoffs(thread, providers)
        });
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
        let summary = heading.then(|| match (running, self.locale) {
            (0, _) => total.to_string(),
            (_, Locale::English) => format!("{running} running"),
            (_, Locale::Korean) => format!("{running}개 실행 중"),
        });
        let now = jiff::Timestamp::now();
        let active = groups
            .active
            .iter()
            .map(|agent| self.render_subagent(agent, now, cx))
            .collect::<Vec<_>>();
        let previous = self.render_previous_agents(&groups, now, cx);
        let body = v_flex()
            .children(active)
            .children(previous)
            .children(
                handoffs
                    .into_iter()
                    .map(|agent| agent_row(agent.driver, SharedString::from(agent.name), cx)),
            )
            .into_any_element();
        Some((body, summary))
    }

    /// The providers of the active server, which name the agents' drivers.
    fn agent_providers(&self) -> &[ServerProvider] {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
            .map(|config| config.providers.as_slice())
            .unwrap_or_default()
    }

    fn render_previous_agents(
        &self,
        groups: &AgentGroups<'_>,
        now: jiff::Timestamp,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let total = groups.previous.len();
        if total == 0 {
            return None;
        }
        let failed = groups.failed_count();
        let expanded = self.previous_agents.expanded;
        let shown = self.previous_agents.visible_count(total);
        let next = self.previous_agents.next_count(total);
        let theme = cx.theme();
        let (muted, danger, hover) = (theme.muted_foreground, theme.danger, theme.accent);
        let label = row(Icon::new(Lucide::Bot), t(cx).previous_agents, cx)
            .id("thread-panel-previous-agents")
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .when(failed > 0, |row| {
                let failed = match self.locale {
                    Locale::English => format!("{failed} failed"),
                    Locale::Korean => format!("{failed}개 실패"),
                };
                row.child(end_text(failed.into(), danger))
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
                this.previous_agents.expanded = !this.previous_agents.expanded;
                cx.notify();
            }));
        let rows = groups
            .previous
            .iter()
            .take(shown)
            .map(|agent| self.render_subagent(agent, now, cx))
            .collect::<Vec<_>>();
        let show_more = (next > 0).then(|| {
            let label = match self.locale {
                Locale::English => format!("Show {next} more"),
                Locale::Korean => format!("{next}개 더 보기"),
            };
            row(Icon::new(IconName::Plus), SharedString::from(label), cx)
                .id("thread-panel-show-more-agents")
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.previous_agents.show_more();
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

    fn render_subagent(
        &self,
        agent: &AgentRow<'_>,
        now: jiff::Timestamp,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = agent.title(self.locale);
        let status = status_label(agent.status(), self.locale);
        let elapsed = agent
            .elapsed(now)
            .map(tern_sidebar_view::text::t(cx).elapsed);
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
                .tooltip(stop_subagent_label(self.locale))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.send(command.clone(), cx);
                }))
        });
        let line = agent_row(agent.driver(self.agent_providers()), title.clone(), cx)
            .id(id.clone())
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(end_text(
                trailing.into(),
                if failed { danger } else { muted },
            ))
            .children(stop)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.close_thread_popover(cx);
                this.focus_handle.focus(window, cx);
                this.open_subagent_tab(child.clone(), cx);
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
}

/// The tooltip of a subagent's Stop button.
pub(in crate::workspace) fn stop_subagent_label(locale: Locale) -> &'static str {
    localized(locale, "Stop subagent", "서브에이전트 중지")
}

/// A row that a provider's logo leads, at the 16px of the panel's icons, so
/// it lines up with the rows an icon leads.
fn agent_row(driver: Option<&str>, label: impl IntoElement, cx: &App) -> Div {
    let mark = h_flex()
        .flex_none()
        .size_4()
        .justify_center()
        .child(tern_providers_view::usage::provider_icon(driver, 16., cx))
        .into_any_element();
    tern_ui::look::thread_panel_row(mark, label, cx)
}

fn localized(locale: Locale, en: &'static str, ko: &'static str) -> &'static str {
    match locale {
        Locale::English => en,
        Locale::Korean => ko,
    }
}

fn status_label(status: SubagentStatus, locale: Locale) -> &'static str {
    let (en, ko) = match status {
        SubagentStatus::Idle => ("Idle", "대기 중"),
        SubagentStatus::Pending => ("Pending", "준비 중"),
        SubagentStatus::Running => ("Running", "실행 중"),
        SubagentStatus::Waiting => ("Waiting", "응답 대기 중"),
        SubagentStatus::Completed => ("Completed", "완료"),
        SubagentStatus::Failed => ("Failed", "실패"),
        SubagentStatus::Cancelled => ("Cancelled", "취소됨"),
        SubagentStatus::Interrupted => ("Stopped", "중지됨"),
        SubagentStatus::Unknown => ("Unknown", "상태 모름"),
    };
    localized(locale, en, ko)
}

#[cfg(test)]
mod tests;
