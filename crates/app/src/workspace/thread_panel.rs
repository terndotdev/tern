//! The thread panel: the thread's session in one card, as upstream's
//! `ThreadDetailsPanel` holds it. `tern_thread_panel_view::card` draws the
//! card and its features' crates draw its sections; the workspace keeps
//! whether it is open and reads what each section shows.

use tern_git_view::thread_panel as git_panel;
use tern_protocol::shell::WorkflowOrigin;
use tern_scheduled_view::host::ScheduledState;
use tern_thread_panel::card::{self as placement, CARD_WIDTH, GAP, PanelFlags};
use tern_thread_panel::sections::Section;
use tern_thread_panel_view::card::{self, Card, Content, Filled, Left, Opened, Pin, Toggle};
use tern_thread_panel_view::resources as resources_view;

use super::*;

mod agents;
mod resources;
#[cfg(test)]
mod tests;
pub(super) use resources::Resources;

/// The panel's card, which asks the window. Which thread is on screen is none of its
/// business, so what it asks is never dropped.
pub(super) fn card(door: &Door, cx: &mut Context<Workspace>) -> Entity<Card> {
    let asks = card::Asks::new(
        door.sending(
            |asked| asked,
            |this, Toggle, _, cx| this.toggle_thread_panel(cx),
            cx,
        ),
        door.sending(
            |Opened(open)| open,
            |this, open, _, cx| this.set_thread_panel_open(open, cx),
            cx,
        ),
        door.sending(
            |asked| asked,
            |this, Left, _, cx| {
                if this.thread_panel_flags(cx).transient() {
                    this.set_thread_panel_open(false, cx);
                }
            },
            cx,
        ),
        door.sending(
            |Pin(pinned)| pinned,
            |this, pinned, _, cx| this.set_thread_panel_pinned(pinned, cx),
            cx,
        ),
        door.sending(
            |choice| choice,
            |_, choice, _, cx| {
                prefs::update_thread_sections(cx, |sections| sections.choose(choice));
            },
            cx,
        ),
    );
    cx.new(|cx| Card::new(asks, cx))
}

impl Workspace {
    /// Whether the screen shows a thread, or a new one, that the panel can
    /// be about.
    fn thread_panel_available(&self) -> bool {
        self.settings.is_none()
            && !self.page_shows()
            && (self.state.draft().is_some()
                || self.selected_thread().is_some()
                || self.state.unlisted_title().is_some())
    }

    /// Whether the conversation has room for the pinned card beside it.
    /// Before the conversation is first laid out, it is taken to have room.
    /// The docks know its width in this frame, before the conversation itself
    /// is laid out, so the card comes and goes with the tab that leaves it
    /// room. Where one takes its place, it is as wide as it last was.
    fn room_for_pinned_card(&self) -> bool {
        let last = f32::from(self.stage.conversations.area.get().size.width);
        placement::has_room(self.docks.conversation_width().unwrap_or(last))
    }

    pub(super) fn thread_panel_flags(&self, cx: &App) -> PanelFlags {
        PanelFlags {
            open: self.state.thread_panel_open(),
            pinned: prefs::get(cx).thread_panel_pinned,
            available: self.thread_panel_available(),
            room: self.room_for_pinned_card(),
        }
    }

    /// Whether the card shows pinned beside the conversation.
    pub(super) fn thread_panel_pinned_here(&self, cx: &App) -> bool {
        self.thread_panel_flags(cx).pinned_here()
    }

    /// Whether the card shows in either form, for the clock that keeps its
    /// times current.
    pub(super) fn thread_panel_shows(&self) -> bool {
        self.state.thread_panel_open() && self.thread_panel_available()
    }

    /// Opens or closes the panel, as the top bar's button and Cmd-Shift-B
    /// do.
    pub(super) fn toggle_thread_panel(&mut self, cx: &mut Context<Self>) {
        self.set_thread_panel_open(!self.state.thread_panel_open(), cx);
    }

    fn set_thread_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.stay_with_thread_card(cx);
        if open && !self.state.thread_panel_open() {
            self.limits_shown(cx);
        }
        self.take(Input::ThreadPanel { open }, cx);
    }

    /// Closes the panel while it is a popover, as an action in it opens a
    /// dialog. A pinned card stays.
    pub(super) fn close_thread_popover(&mut self, cx: &mut Context<Self>) {
        if !self.thread_panel_pinned_here(cx) {
            self.set_thread_panel_open(false, cx);
        }
    }

    fn set_thread_panel_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        self.stay_with_thread_card(cx);
        let open = self.thread_panel_flags(cx).pin(pinned).open;
        prefs::set_thread_panel_pinned(pinned, cx);
        self.take(Input::ThreadPanel { open }, cx);
    }

    /// The popover no longer waits to close, as something else decides over it.
    pub(super) fn stay_with_thread_card(&self, cx: &mut Context<Self>) {
        self.stage
            .chrome
            .thread_card
            .update(cx, |card, _| card.stay());
    }

    /// The pointer left the window, or the user did, which closes the popover in a moment.
    pub(super) fn leave_thread_card(&self, window: &Window, cx: &mut Context<Self>) {
        self.show_thread_card(cx);
        let card = &self.stage.chrome.thread_card;
        card.update(cx, |card, cx| card.leave(window, cx));
    }

    /// Tells the card where it shows now.
    fn show_thread_card(&self, cx: &mut Context<Self>) {
        let flags = self.thread_panel_flags(cx);
        let card = &self.stage.chrome.thread_card;
        card.update(cx, |card, _| card.show(flags));
    }

    /// The top bar's button, upstream's `PanelLayoutControls` toggle.
    pub(super) fn render_thread_panel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        self.show_thread_card(cx);
        #[expect(
            clippy::disallowed_methods,
            reason = "the popover draws its sections once this update is over"
        )]
        let workspace = cx.weak_entity();
        card::button(
            &self.stage.chrome.thread_card,
            tern_panel_view::top_bar::BAR_BUTTON,
            &ToggleThreadPanel,
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.thread_card_content(cx))
                    .ok()
            },
            cx,
        )
    }

    /// The card pinned in the conversation's top right corner, when it
    /// shows there.
    pub(super) fn render_pinned_thread_card(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.thread_panel_pinned_here(cx) {
            return None;
        }
        self.show_thread_card(cx);
        let content = self.thread_card_content(cx);
        let height = f32::from(self.stage.conversations.area.get().size.height);
        let card = &self.stage.chrome.thread_card;
        Some(card::pinned_card(card, content, height, window, cx))
    }

    /// The room the conversation keeps on its right for the pinned card.
    pub(super) fn pinned_card_room(&self, cx: &App) -> Pixels {
        if self.thread_panel_pinned_here(cx) {
            px(CARD_WIDTH + GAP)
        } else {
            px(0.)
        }
    }

    /// The sections that show and have something to show.
    fn thread_card_content(&self, cx: &mut Context<Self>) -> Content {
        let choices = prefs::get(cx).thread_sections;
        let sections = Section::ALL
            .into_iter()
            .filter(|section| choices.is_visible(*section))
            .filter_map(|section| {
                let mut summary_tooltip = None;
                let (rows, summary) = match section {
                    Section::Workspace => self.render_workspace_section(cx)?,
                    Section::Resources => {
                        let sample = self.thread_resources.sample.as_ref()?;
                        summary_tooltip = resources_view::shared_tooltip(sample, cx);
                        resources_view::section(sample, cx)?
                    }
                    Section::Git => self.render_git_section(cx)?,
                    Section::Automations => self.render_automations_section(cx)?,
                    Section::Workflows => self.render_workflows_section(cx)?,
                    Section::Agents => {
                        let (rows, summary) =
                            self.render_agents_section(choices.is_folded(section), cx)?;
                        return Some(Filled {
                            section,
                            summary,
                            summary_tooltip,
                            rows,
                        });
                    }
                    Section::Tasks => self.render_tasks_section(cx)?,
                    Section::Limits => (self.render_limits(cx)?, String::new()),
                    Section::Context => self.render_context_section(cx)?,
                };
                Some(Filled {
                    section,
                    summary: Some(summary),
                    summary_tooltip,
                    rows,
                })
            })
            .collect();
        Content { sections, choices }
    }

    /// The machine the thread runs on and its folder.
    fn render_workspace_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let machine = self
            .servers()
            .active_key()
            .and_then(|active| {
                self.server_names()
                    .into_iter()
                    .find(|(key, _)| key == active)
                    .map(|(_, name)| name)
            })
            .filter(|name| !name.is_empty());
        let (folder, worktree) = match self.selected_thread() {
            Some(thread) if self.state.draft().is_none() => match &thread.worktree_path {
                Some(path) => (Some(path.clone()), !self.is_without_project(thread)),
                None => (self.thread_folder(), false),
            },
            _ if self.state.draft().is_some() => {
                (self.state.draft_root().map(str::to_owned), false)
            }
            _ => (
                self.project_here()
                    .map(|project| project.workspace_root.clone()),
                false,
            ),
        };
        git_panel::workspace_section(machine, folder, worktree, cx)
    }

    /// The branch, its pull request, the changes and the Git actions.
    fn render_git_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let thread = self.selected_thread()?;
        let checkout = self.checkout_for(thread, true);
        let status = self.git_status().filter(|status| status.is_repo);
        let branch = tern_sidebar_view::hover_card::branch_label(thread, checkout, cx)?;
        let recorded = tern_sidebar_view::hover_card::branch_context(thread, checkout, cx);
        let panel = git_panel::GitPanel {
            branch,
            recorded,
            status,
            pull_request: self.thread_pull_request().map(|(_, link)| link),
            action: self.git_action_row(cx),
        };
        Some(git_panel::git_section(panel, &self.git_asks(cx), cx))
    }

    /// The scheduled tasks whose runs go to the thread, each saying where
    /// it stands. A click opens them in the settings.
    fn render_automations_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let thread = self.selected_thread()?;
        let ScheduledState::Loaded(list) = &self.active_run()?.old.scheduled else {
            return None;
        };
        tern_scheduled_view::thread_panel::automations_section(
            list,
            &self.shell().threads,
            &thread.id,
            cx,
        )
    }

    /// The agent's newest task list, in the card's task list section.
    fn render_tasks_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        self.state.draft().is_none().then_some(())?;
        let steps = self.stage.conversations.main.read(cx).task_list()?;
        tern_thread_panel_view::tasks::section(steps, cx)
    }

    /// The model's context window, shown only when the thread has usage to
    /// show.
    fn render_context_section(&self, cx: &App) -> Option<(AnyElement, String)> {
        let usage = self.stage.conversations.main.read(cx).context_usage()?;
        Some(tern_conversation_view::context_usage::section(usage, cx))
    }
}

impl tern_scheduled_view::thread_panel::Host for Workspace {
    fn show_scheduled_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_scheduled_tasks(false, window, cx);
    }
}

impl tern_scheduled_view::thread_panel::WorkflowsHost for Workspace {
    fn show_workflow_step(
        &mut self,
        step: WorkflowOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_thread_popover(cx);
        self.open_workflow_step(step, window, cx);
    }

    fn show_step_thread(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let open = |this: &mut Self, cx: &mut Context<Self>| {
            this.click_thread(thread, Modifiers::default(), window, cx);
        };
        self.open_beside_workflows(open, cx);
    }
}
