//! The thread panel: the thread's session in one card, as upstream's
//! `ThreadDetailsPanel` holds it. `tern_thread_panel_view::card` draws the
//! card; the workspace keeps whether it is open, closes the popover as the
//! pointer leaves it, and gives the rows of each section but the task
//! list's and the context's.

use std::time::Duration;

use tern_git::branches;
use tern_scheduled_view::host::ScheduledState;
use tern_thread_panel::card::{self as placement, CARD_WIDTH, GAP, PanelFlags};
use tern_thread_panel::sections::{Section, SectionChoices};
use tern_thread_panel_view::card::{self, end_text};
pub(super) use tern_thread_panel_view::card::{row, row_with};

use super::*;

mod agents;
#[cfg(test)]
mod tests;
pub(super) use agents::PreviousAgents;

/// Time to move between the title bar button and its card.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

pub(super) struct PanelHover {
    focus: FocusHandle,
    timer: Option<Task<()>>,
    guard_blur: Option<Subscription>,
}

impl PanelHover {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            timer: None,
            guard_blur: None,
        }
    }

    fn cancel(&mut self) {
        self.timer = None;
        self.guard_blur = None;
    }

    fn focused_guard(
        panel: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<FocusHandle> {
        let focused = window.focused(cx)?;
        if !panel.contains(&focused, window) {
            return None;
        }
        // The panel's dropdowns and context menus use GPUI Kit's PopupMenu.
        // Ordinary buttons can take focus too, so only menus and text inputs
        // inside this card protect it from automatic dismissal.
        (window
            .context_stack()
            .iter()
            .any(|context| context.contains("PopupMenu"))
            || window.focused_input(cx).is_some())
        .then_some(focused)
    }
}

impl Workspace {
    /// Whether the screen shows a thread, or a new one, that the panel can
    /// be about.
    fn thread_panel_available(&self) -> bool {
        self.settings.is_none()
            && !self.page_shows()
            && (self.draft.is_some()
                || self.selected_thread().is_some()
                || self.opened_subagent_title.is_some())
    }

    /// Whether the conversation has room for the pinned card beside it.
    /// Before the conversation is first laid out, it is taken to have room.
    fn room_for_pinned_card(&self) -> bool {
        placement::has_room(f32::from(self.thread_panel_area.get().size.width))
    }

    fn thread_panel_flags(&self, cx: &App) -> PanelFlags {
        PanelFlags {
            open: self.thread_panel_open,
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
        self.thread_panel_open && self.thread_panel_available()
    }

    /// Opens or closes the panel, as the top bar's button and Cmd-Shift-B
    /// do.
    pub(super) fn toggle_thread_panel(&mut self, cx: &mut Context<Self>) {
        self.set_thread_panel_open(!self.thread_panel_open, cx);
    }

    fn set_thread_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.thread_panel_hover.cancel();
        if open && !self.thread_panel_open {
            self.limits_shown(cx);
            self.refresh_git();
        }
        self.thread_panel_open = open;
        cx.notify();
    }

    /// Closes the panel while it is a popover, as an action in it opens a
    /// dialog. A pinned card stays.
    pub(super) fn close_thread_popover(&mut self, cx: &mut Context<Self>) {
        if !self.thread_panel_pinned_here(cx) {
            self.set_thread_panel_open(false, cx);
        }
    }

    fn set_thread_panel_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        self.thread_panel_hover.cancel();
        self.thread_panel_open = self.thread_panel_flags(cx).pin(pinned).open;
        prefs::set_thread_panel_pinned(pinned, cx);
        cx.notify();
    }

    fn thread_popover_is_transient(&self, cx: &App) -> bool {
        self.thread_panel_flags(cx).transient()
    }

    pub(super) fn schedule_thread_popover_dismissal(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let hover = &self.thread_panel_hover;
        if hover.timer.is_some()
            || hover.guard_blur.is_some()
            || !self.thread_popover_is_transient(cx)
        {
            return;
        }

        self.thread_panel_hover.timer = Some(cx.spawn_in(window, async |workspace, cx| {
            cx.background_executor().timer(CLOSE_GRACE).await;
            let _ = workspace.update_in(cx, |this, window, cx| {
                this.thread_panel_hover.timer = None;
                if !this.thread_popover_is_transient(cx) {
                    return;
                }
                if let Some(guard) =
                    PanelHover::focused_guard(&this.thread_panel_hover.focus, window, cx)
                {
                    this.thread_panel_hover.guard_blur =
                        Some(cx.on_focus_out(&guard, window, |this, _, window, cx| {
                            this.thread_panel_hover.guard_blur = None;
                            this.schedule_thread_popover_dismissal(window, cx);
                        }));
                } else {
                    this.set_thread_panel_open(false, cx);
                }
            });
        }));
    }

    /// The top bar's button, upstream's `PanelLayoutControls` toggle.
    pub(super) fn render_thread_panel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        card::button(self, cx)
    }

    /// The card pinned in the conversation's top right corner, when it
    /// shows there.
    pub(super) fn render_pinned_thread_card(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        card::pinned_card(self, window, cx)
    }

    /// The room the conversation keeps on its right for the pinned card.
    pub(super) fn pinned_card_room(&self, cx: &App) -> Pixels {
        if self.thread_panel_pinned_here(cx) {
            px(CARD_WIDTH + GAP)
        } else {
            px(0.)
        }
    }

    /// The sections that show and have something to show, in order, each
    /// with the summary its heading carries when it has one.
    fn thread_sections(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<(Section, Option<String>, AnyElement)> {
        let choices = prefs::get(cx).thread_sections;
        Section::ALL
            .into_iter()
            .filter(|section| choices.is_visible(*section))
            .filter_map(|section| {
                let (body, summary) = match section {
                    Section::Workspace => self.render_workspace_section(cx)?,
                    Section::Git => self.render_git_section(cx)?,
                    Section::Automations => self.render_automations_section(cx)?,
                    Section::Agents => {
                        let (body, summary) =
                            self.render_agents_section(choices.is_folded(section), cx)?;
                        return Some((section, summary, body));
                    }
                    Section::Tasks => self.render_tasks_section(cx)?,
                    Section::Limits => (self.render_limits(cx)?, String::new()),
                    Section::Context => self.render_context_section(cx)?,
                };
                Some((section, Some(summary), body))
            })
            .collect()
    }

    /// The machine the thread runs on and its folder.
    fn render_workspace_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let git = tern_git_view::text::t(cx);
        let machine = self
            .servers
            .active_key()
            .and_then(|active| {
                self.server_names()
                    .into_iter()
                    .find(|(key, _)| key == active)
                    .map(|(_, name)| name)
            })
            .filter(|name| !name.is_empty());
        let (folder, worktree) = match self.selected_thread() {
            Some(thread) if self.draft.is_none() => match &thread.worktree_path {
                Some(path) => (Some(path.clone()), true),
                None => (self.thread_folder(), false),
            },
            _ => (
                self.project_here()
                    .map(|project| project.workspace_root.clone()),
                false,
            ),
        };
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
            row(icon.into(), name, cx)
                .id("thread-panel-folder")
                .when(worktree, |this| {
                    this.child(end_text(git.worktree.into(), muted))
                })
                .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
        });
        let body = v_flex()
            .children(machine.map(|name| row(Lucide::Laptop.into(), SharedString::from(name), cx)))
            .children(folder_row)
            .into_any_element();
        Some((body, summary))
    }

    /// The branch, its pull request, the changes and the Git actions.
    fn render_git_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let thread = self.selected_thread().filter(|_| self.draft.is_none())?;
        let checkout = self.checkout_for(thread, true);
        let status = self.git_status().filter(|status| status.is_repo);
        let branch = tern_sidebar_view::hover_card::branch_label(thread, checkout, cx)?;
        let recorded = tern_sidebar_view::hover_card::branch_context(thread, checkout, cx);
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
        let branch_row = row(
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
            row(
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
        let pull_request = self.thread_pull_request().map(|(_, link)| {
            let state = link.snapshot.as_ref().map_or(
                tern_git::pull_request::DisplayState::Open,
                |snapshot| {
                    tern_git::pull_request::DisplayState::of(snapshot.state, snapshot.is_draft)
                },
            );
            let color = tern_git_view::pull_request_panel::tone_color(state.tone(), cx);
            let title = link
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.title.clone())
                .unwrap_or_default();
            row(
                Icon::empty()
                    .path(tern_git_view::pull_request_panel::state_icon(state))
                    .text_color(color),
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
            .on_click(cx.listener(|this, _, window, cx| this.open_pull_request(window, cx)))
        });
        let changes = status.map(|status| {
            let tree = &status.working_tree;
            let files = tree.files.len();
            row(
                Lucide::FileDiff.into(),
                SharedString::from(if files == 0 && !status.has_working_tree_changes {
                    t.no_changes.to_owned()
                } else {
                    (t.files_changed)(files)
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
            .on_click(cx.listener(|this, _, _, cx| this.open_changes(None, cx)))
        });
        let actions = self.render_git_actions(cx);
        let body = v_flex()
            .child(branch_row)
            .children(checkout_context)
            .children(pull_request)
            .children(changes)
            .children(actions)
            .into_any_element();
        Some((body, summary))
    }

    /// The scheduled tasks whose runs go to the thread, each saying where
    /// it stands. A click opens them in the settings.
    fn render_automations_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        let thread = self.selected_thread().filter(|_| self.draft.is_none())?;
        let ScheduledState::Loaded(list) = &self.servers.active()?.scheduled else {
            return None;
        };
        let threads = &self.shell().threads;
        let tasks: Vec<_> = list
            .tasks
            .iter()
            .filter(|task| {
                tern_scheduled::schedule::latest_run_thread(task, threads) == Some(&thread.id)
            })
            .collect();
        if tasks.is_empty() {
            return None;
        }
        let now = jiff::Timestamp::now();
        let (muted, hover) = (cx.theme().muted_foreground, cx.theme().accent);
        let rows = tasks.iter().enumerate().map(|(index, task)| {
            let state = tern_scheduled_view::scheduled_tasks::task_state(task, now, cx);
            row(
                Icon::empty().path("icons/calendar-clock.svg"),
                SharedString::from(task.title.clone()),
                cx,
            )
            .id(("thread-panel-automation", index))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(end_text(state.into(), muted))
            .on_click(
                cx.listener(|this, _, window, cx| this.open_scheduled_tasks(false, window, cx)),
            )
        });
        let body = v_flex()
            .children(rows.collect::<Vec<_>>())
            .into_any_element();
        Some((body, tasks.len().to_string()))
    }

    /// The agent's newest task list, in the card's task list section.
    fn render_tasks_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        self.draft.is_none().then_some(())?;
        let steps = self.thread_view.read(cx).task_list()?;
        tern_thread_panel_view::tasks::section(steps, cx)
    }

    /// The model's context window, shown only when the thread has usage to
    /// show.
    fn render_context_section(&self, cx: &App) -> Option<(AnyElement, String)> {
        let usage = self.thread_view.read(cx).context_usage()?;
        Some(tern_conversation_view::context_usage::section(usage, cx))
    }
}

impl card::Host for Workspace {
    const BUTTON_SIZE: f32 = title_bar::BAR_BUTTON;

    fn toggle_action() -> Box<dyn Action> {
        Box::new(ToggleThreadPanel)
    }

    fn panel_flags(&self, cx: &App) -> PanelFlags {
        self.thread_panel_flags(cx)
    }

    fn panel_area(&self) -> Bounds<Pixels> {
        self.thread_panel_area.get()
    }

    fn panel_focus(&self) -> &FocusHandle {
        &self.thread_panel_hover.focus
    }

    fn panel_sections(&self, cx: &mut Context<Self>) -> Vec<(Section, Option<String>, AnyElement)> {
        self.thread_sections(cx)
    }

    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.toggle_thread_panel(cx);
    }

    fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.set_thread_panel_open(open, cx);
    }

    fn set_panel_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        self.set_thread_panel_pinned(pinned, cx);
    }

    fn panel_pointer_moved(&mut self, inside: bool, window: &mut Window, cx: &mut Context<Self>) {
        if inside {
            self.thread_panel_hover.cancel();
        } else {
            self.schedule_thread_popover_dismissal(window, cx);
        }
    }

    fn section_choices(cx: &App) -> SectionChoices {
        prefs::get(cx).thread_sections
    }

    fn update_section_choices(cx: &mut App, change: impl FnOnce(&mut SectionChoices)) {
        prefs::update_thread_sections(cx, change);
    }
}
