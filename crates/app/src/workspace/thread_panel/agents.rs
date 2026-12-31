//! The thread panel's agents section over the workspace's state: what it
//! reads of the thread on screen, and what a click in it does.
//! `tern_thread_panel_view::agents` draws it.

use tern_protocol::command::Command;
use tern_protocol::server::ServerProvider;
use tern_thread_panel::agents::{AgentGroups, SubagentsFold};
use tern_thread_panel_view::agents::{self, Agents, Summary};

use super::*;

impl Workspace {
    /// What the Agents section says of `child`, a subagent of the thread on
    /// screen.
    pub(in crate::workspace) fn subagent_summary(&self, child: &ThreadId, cx: &App) -> Summary {
        let parent = self.selected.as_ref().filter(|_| self.draft.is_none());
        agents::summary(
            parent,
            child,
            self.thread_view.read(cx).subagents(),
            &self.shell().threads,
            self.agent_providers(),
            cx,
        )
    }

    /// Whether the section shows how long a subagent at work has taken, which
    /// changes by the second.
    pub(in crate::workspace) fn thread_panel_agent_clock(&self, cx: &App) -> bool {
        self.thread_panel_shows()
            && self.draft.is_none()
            && prefs::get(cx).thread_sections.is_visible(Section::Agents)
            && !prefs::get(cx).thread_sections.is_folded(Section::Agents)
            && self.subagents_fold.is_open(true)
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
        let records = self.thread_view.read(cx).subagents();
        let providers = self.agent_providers();
        let handoffs = self.selected_thread().map_or_else(Vec::new, |thread| {
            tern_sidebar::hover_card::handoffs(thread, providers)
        });
        let agents = Agents {
            groups: AgentGroups::collect(parent, records, &self.shell().threads),
            handoffs: handoffs
                .into_iter()
                .map(|agent| (agent.driver, agent.name.into()))
                .collect(),
            providers,
            fold: &self.subagents_fold,
        };
        agents::section(agents, folded, cx)
    }

    /// The providers of the active server, which name the agents' drivers.
    fn agent_providers(&self) -> &[ServerProvider] {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
            .map(|config| config.providers.as_slice())
            .unwrap_or_default()
    }
}

impl agents::Host for Workspace {
    fn provider_mark(driver: Option<&str>, size: f32, cx: &App) -> AnyElement {
        tern_providers_view::usage::provider_icon(driver, size, cx)
    }

    fn subagents_fold(&mut self) -> &mut SubagentsFold {
        &mut self.subagents_fold
    }

    fn show_subagent(&mut self, child: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_thread_popover(cx);
        self.stage.chrome.focus_handle.focus(window, cx);
        self.open_subagent_tab(child, cx);
    }

    fn stop_subagent(&mut self, command: Command, cx: &mut Context<Self>) {
        self.send(command, Origin::Conversation, cx);
    }
}
