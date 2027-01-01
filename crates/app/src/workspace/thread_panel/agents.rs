//! The thread panel's agents section over the workspace's state: what it
//! reads of the thread on screen, and what a click in it does.
//! `tern_thread_panel_view::agents` draws it.

use tern_protocol::server::ServerProvider;
use tern_providers_view::usage::provider_icon;
use tern_thread_panel::agents::AgentGroups;
use tern_thread_panel_view::agents::{self, Agents, Asks, ShowSubagent, StopSubagent, Summary};

use super::*;

impl Workspace {
    /// What the Agents section says of `child`, a subagent of the thread on
    /// screen.
    pub(in crate::workspace) fn subagent_summary(&self, child: &ThreadId, cx: &App) -> Summary {
        let parent = self.state.selected();
        agents::summary(
            parent,
            child,
            self.stage.conversations.main.read(cx).subagents(cx),
            &self.shell().threads,
            self.agent_providers(),
            cx,
        )
    }

    /// Whether the section shows how long a subagent at work has taken, which
    /// changes by the second.
    pub(in crate::workspace) fn thread_panel_agent_clock(&self, cx: &App) -> bool {
        self.thread_panel_shows()
            && self.state.draft().is_none()
            && prefs::get(cx).thread_sections.is_visible(Section::Agents)
            && !prefs::get(cx).thread_sections.is_folded(Section::Agents)
            && self
                .state
                .agents_fold()
                .is_some_and(|fold| fold.is_open(true))
            && self
                .stage
                .conversations
                .main
                .read(cx)
                .subagents(cx)
                .iter()
                .any(|agent| agent.child_thread_id.is_some() && agent.status.is_active())
    }

    pub(super) fn render_agents_section(
        &self,
        folded: bool,
        cx: &Context<Self>,
    ) -> Option<(AnyElement, Option<String>)> {
        let parent = self.state.selected()?;
        let records = self.stage.conversations.main.read(cx).subagents(cx);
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
            fold: self.state.agents_fold()?,
            mark: provider_icon,
        };
        agents::section(agents, &self.agents_asks(cx), folded, cx)
    }

    /// What the section asks by, of the thread it is drawn for.
    fn agents_asks(&self, cx: &Context<Self>) -> Asks {
        let place = self.state.place();
        Asks::new(
            self.sending(
                move |fold| Input::At(place, Ask::FoldAgents(fold)),
                |this, input, _, cx| this.take(input, cx),
                cx,
            ),
            self.on_click(
                |this, ShowSubagent(child), window, cx| {
                    this.close_thread_popover(cx);
                    this.stage.chrome.focus_handle.focus(window, cx);
                    this.open_subagent_tab(child, cx);
                },
                cx,
            ),
            self.on_click(
                |this, StopSubagent(command), _, cx| this.send(command, Origin::Conversation, cx),
                cx,
            ),
        )
    }

    /// The providers of the active server, which name the agents' drivers.
    fn agent_providers(&self) -> &[ServerProvider] {
        self.servers()
            .active()
            .and_then(|server| server.config())
            .map(|config| config.providers.as_slice())
            .unwrap_or_default()
    }
}
