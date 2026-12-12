//! The thread panel: the thread's session in one card, as upstream's
//! `ThreadDetailsPanel` holds it. The top bar's button and Cmd-Shift-B
//! open it as a popover under the button; its pin keeps it beside the
//! conversation, in the conversation's top right corner, where there is
//! room for both. Its sections fold to one line that sums them up.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::popover::Popover;
use tern_git::branches;
use tern_protocol::thread::PlanStepStatus;
use tern_scheduled_view::host::ScheduledState;

use super::*;
use crate::thread_sections::Section;

mod agents;
mod context;
#[cfg(test)]
mod tests;
pub(super) use agents::PreviousAgents;

/// The summary a section's heading shows: none for the usage limits, whose
/// rows show every agent's windows, and the work space's only while folded,
/// as its rows say the same.
fn heading_summary(section: Section, summary: Option<String>, folded: bool) -> Option<String> {
    summary.filter(|summary| {
        !summary.is_empty()
            && section != Section::Limits
            && (folded || section != Section::Workspace)
    })
}

/// How wide the card is, a little wider than upstream's 280px.
pub(super) const CARD_WIDTH: f32 = 300.;
/// The room around the pinned card, upstream's `THREAD_DETAILS_CARD_GAP`.
const GAP: f32 = 12.;
/// The narrowest the conversation gets beside the pinned card. Narrower,
/// the card opens as a popover instead.
const MIN_CHAT_WIDTH: f32 = 480.;
/// The height of a row, upstream's `h-8`.
const ROW: f32 = 32.;
/// Time to move between the title bar button and its card.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// What decides where the card shows, apart from the workspace so its
/// rules can be checked on their own.
#[derive(Clone, Copy, Debug)]
struct PanelFlags {
    /// Whether the user opened the panel.
    open: bool,
    /// Whether the pin is on, as the prefs keep it.
    pinned: bool,
    /// Whether the screen shows a thread the panel can be about.
    available: bool,
    /// Whether the conversation has room for the pinned card beside it.
    room: bool,
}

impl PanelFlags {
    /// Whether the card shows pinned beside the conversation.
    fn pinned_here(self) -> bool {
        self.open && self.pinned && self.available && self.room
    }

    /// Whether the card shows as a popover under the top bar's button.
    fn popover_open(self) -> bool {
        self.open && self.available && !self.pinned_here()
    }

    /// Whether the card is a popover that closes as the pointer leaves it.
    fn transient(self) -> bool {
        self.open && self.available && !self.pinned
    }

    /// The flags once the pin turns `pinned`. Pinning keeps the card open,
    /// beside the conversation where there is room. Unpinning closes it at
    /// once: left open, it would show again as a popover under the button
    /// that waits for the pointer to move before it closes.
    fn pin(self, pinned: bool) -> Self {
        Self {
            open: pinned,
            pinned,
            ..self
        }
    }
}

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
        let width = f32::from(self.thread_panel_area.get().size.width);
        width == 0. || width >= CARD_WIDTH + 2. * GAP + MIN_CHAT_WIDTH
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

    /// Whether the card shows as a popover under the top bar's button.
    fn thread_popover_open(&self, cx: &App) -> bool {
        self.thread_panel_flags(cx).popover_open()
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

    fn thread_popover_pointer_listener(
        &self,
        trigger: Rc<Cell<Bounds<Pixels>>>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        // Use actual pointer events. A redraw after window exit can still see
        // the last pointer coordinates on the card.
        let on_move = cx.listener(move |this, inside: &bool, window, cx| {
            if *inside {
                this.thread_panel_hover.cancel();
            } else {
                this.schedule_thread_popover_dismissal(window, cx);
            }
        });
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && window.is_window_active() {
                        let inside = bounds.contains(&event.position)
                            || trigger.get().contains(&event.position);
                        on_move(&inside, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    /// The top bar's button, upstream's `PanelLayoutControls` toggle. While
    /// the card is not pinned beside the conversation, it anchors the
    /// popover.
    pub(super) fn render_thread_panel_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let available = self.thread_panel_available();
        let button = Button::new("toggle-thread-panel")
            .ghost()
            .small()
            .size(px(title_bar::BAR_BUTTON))
            .icon(Lucide::SquareMenu)
            .selected(self.thread_panel_open && available)
            .disabled(!available)
            .tooltip_with_action(t.thread_panel, &ToggleThreadPanel, None);
        if self.thread_panel_pinned_here(cx) || !available {
            return button
                .on_click(cx.listener(|this, _, _, cx| this.toggle_thread_panel(cx)))
                .into_any_element();
        }
        let workspace = cx.weak_entity();
        let changed = workspace.clone();
        let transient = self.thread_popover_is_transient(cx);
        let trigger_bounds = Rc::new(Cell::new(Bounds::default()));
        let measure_trigger = trigger_bounds.clone();
        let popover =
            Popover::new("thread-panel")
                .anchor(Anchor::TopRight)
                .open(self.thread_popover_open(cx))
                .on_open_change(move |open, _, cx| {
                    let _ = changed.update(cx, |this, cx| this.set_thread_panel_open(*open, cx));
                })
                .trigger(button)
                .track_focus(&self.thread_panel_hover.focus)
                .p_0()
                .rounded(px(look::RADIUS_XL))
                .content(move |_, window, cx| {
                    workspace
                        .update(cx, |this, cx| {
                            div()
                                .relative()
                                .track_focus(&this.thread_panel_hover.focus)
                                .child(this.render_thread_card(true, window, cx))
                                .when(transient, |card| {
                                    card.child(this.thread_popover_pointer_listener(
                                        trigger_bounds.clone(),
                                        cx,
                                    ))
                                })
                        })
                        .unwrap_or_else(|_| div())
                });
        div()
            .relative()
            .child(popover)
            .when(transient, |trigger| {
                trigger.child(
                    canvas(
                        move |bounds, _, _| measure_trigger.set(bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
            .into_any_element()
    }

    /// The card pinned in the conversation's top right corner, when it
    /// shows there.
    pub(super) fn render_pinned_thread_card(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.thread_panel_pinned_here(cx) {
            return None;
        }
        let theme = cx.theme();
        let card = div()
            .absolute()
            .top(px(GAP))
            .right(px(GAP))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(px(look::RADIUS_XL))
            .shadow_lg()
            .overflow_hidden()
            .child(self.render_thread_card(false, window, cx));
        Some(card.into_any_element())
    }

    /// The room the conversation keeps on its right for the pinned card.
    pub(super) fn pinned_card_room(&self, cx: &App) -> Pixels {
        if self.thread_panel_pinned_here(cx) {
            px(CARD_WIDTH + GAP)
        } else {
            px(0.)
        }
    }

    /// The card's header and its sections.
    fn render_thread_card(
        &self,
        popover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let viewport = f32::from(window.viewport_size().height);
        let area = f32::from(self.thread_panel_area.get().size.height);
        // Upstream's popover stops 6.5rem short of the window; the pinned
        // card keeps its gap above and below in the conversation.
        let max_height = if popover || area == 0. {
            viewport - 104.
        } else {
            area - 2. * GAP
        };
        let pinned = prefs::get(cx).thread_panel_pinned;
        let pin_tooltip = if pinned {
            t.unpin_thread_panel
        } else {
            t.pin_thread_panel
        };
        let header =
            h_flex()
                .flex_none()
                .h(px(40.))
                .pl(px(14.))
                .pr_2()
                .gap(px(6.))
                .border_b_1()
                .border_color(border)
                .child(Icon::new(Lucide::SquareMenu).size_4().text_color(muted))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .font_semibold()
                        .child(t.thread_panel_title),
                )
                .child(
                    look::icon_button("thread-panel-pin", Lucide::Pin, pin_tooltip)
                        .selected(pinned)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_thread_panel_pinned(!pinned, cx)
                        })),
                )
                .child(
                    look::icon_button(
                        "thread-panel-items",
                        IconName::Ellipsis,
                        t.choose_thread_sections,
                    )
                    .dropdown_menu(|menu, _, cx| sections_menu(menu, cx)),
                );
        let sections = self.thread_sections(cx);
        let body = if sections.is_empty() {
            div()
                .p_4()
                .text_xs()
                .text_color(muted)
                .child(t.thread_panel_empty)
                .into_any_element()
        } else {
            let folded = prefs::get(cx).thread_sections;
            v_flex()
                .px(px(6.))
                .pt_1()
                .pb(px(6.))
                .children(sections.into_iter().enumerate().map(
                    |(index, (section, summary, body))| {
                        let is_folded = folded.is_folded(section);
                        self.render_section(section, summary, body, is_folded, index > 0, cx)
                    },
                ))
                .into_any_element()
        };
        v_flex()
            .id("thread-panel")
            .w(px(CARD_WIDTH))
            .max_h(px(max_height.max(160.)))
            .child(header)
            .child(
                div()
                    .id("thread-panel-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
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

    /// A section: its heading, which folds it, and its rows below unless
    /// folded. The heading carries the summary, but the work space's only
    /// while folded, as its rows say the same.
    fn render_section(
        &self,
        section: Section,
        summary: Option<String>,
        body: AnyElement,
        folded: bool,
        divided: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.accent);
        let show_heading = summary.is_some();
        let heading = h_flex()
            .id(ElementId::Name(
                format!("thread-section-{}", section.key()).into(),
            ))
            .h(px(28.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(look::RADIUS_MD))
            .text_color(muted)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(
                Icon::new(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size_3(),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .font_medium()
                    .child(section_title(section, cx)),
            )
            .when_some(
                heading_summary(section, summary, folded),
                |heading, summary| {
                    heading.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_xs()
                            .child(summary),
                    )
                },
            )
            .on_click(move |_, _, cx| {
                prefs::update_thread_sections(cx, |sections| sections.set_folded(section, !folded))
            });
        v_flex()
            .pt_0p5()
            .pb_1()
            .when(divided, |this| {
                this.border_t_1().border_color(border).pt_1()
            })
            .when(show_heading, |this| this.child(heading))
            .when(!folded, |this| this.child(body))
            .into_any_element()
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

    /// The agent's newest task list, each task marked done, under way or
    /// to do, as the conversation's task row lists them.
    fn render_tasks_section(&self, cx: &mut Context<Self>) -> Option<(AnyElement, String)> {
        self.draft.is_none().then_some(())?;
        let steps = self.thread_view.read(cx).task_list()?;
        if steps.is_empty() {
            return None;
        }
        let t = t(cx);
        let done = steps
            .iter()
            .filter(|step| step.status == PlanStepStatus::Completed)
            .count();
        let summary = (t.tasks_done)(done, steps.len());
        let theme = cx.theme();
        let (muted, text) = (theme.muted_foreground, theme.foreground.opacity(0.8));
        let rows = steps.into_iter().map(|step| {
            let completed = step.status == PlanStepStatus::Completed;
            let mark = match step.status {
                PlanStepStatus::Completed => "✓",
                PlanStepStatus::Running => "◐",
                PlanStepStatus::Pending | PlanStepStatus::Unknown => "○",
            };
            h_flex()
                .min_h(px(26.))
                .px(px(10.))
                .gap_2()
                .text_size(px(13.))
                .child(
                    div()
                        .w_4()
                        .flex_none()
                        .text_center()
                        .text_color(muted)
                        .child(mark),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_color(if completed { muted } else { text })
                        .when(completed, |this| this.line_through())
                        .child(step.text),
                )
        });
        let body = v_flex()
            .children(rows.collect::<Vec<_>>())
            .into_any_element();
        Some((body, summary))
    }
}

/// A row of the card, upstream's panel row: 32px, its 16px icon in muted
/// text, then its label in 13px medium text at 80%. Whatever follows sits
/// at its end.
pub(super) fn row(icon: Icon, label: impl IntoElement, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    let icon = icon
        .size_4()
        .flex_none()
        .text_color(muted)
        .into_any_element();
    row_with(icon, label, cx)
}

/// A row with something other than an icon in the icon's 16px column.
pub(super) fn row_with(lead: AnyElement, label: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .min_h(px(ROW))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(look::RADIUS_LG))
        .text_size(px(13.))
        .font_medium()
        .text_color(cx.theme().foreground.opacity(0.8))
        .child(lead)
        .child(div().flex_1().min_w_0().truncate().child(label))
}

/// Muted text at a row's end.
fn end_text(text: SharedString, color: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .max_w(px(150.))
        .truncate()
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .text_color(color)
        .child(text)
}

fn section_title(section: Section, cx: &App) -> &'static str {
    let t = t(cx);
    match section {
        Section::Workspace => t.section_workspace,
        Section::Git => t.section_git,
        Section::Automations => t.section_automations,
        Section::Agents => t.section_agents,
        Section::Tasks => t.section_tasks,
        Section::Limits => t.usage_limits,
        Section::Context => t.section_context,
    }
}

/// The ⋯ menu: a checked item per section, as upstream's
/// `ThreadDetailsItemsMenu`, and going back to the default.
fn sections_menu(menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let choices = prefs::get(cx).thread_sections;
    let t = t(cx);
    let menu = Section::ALL.into_iter().fold(menu, |menu, section| {
        let visible = choices.is_visible(section);
        menu.item(
            PopupMenuItem::new(section_title(section, cx))
                .checked(visible)
                .on_click(move |_, _, cx| {
                    prefs::update_thread_sections(cx, |sections| {
                        sections.set_visible(section, !visible)
                    })
                }),
        )
    });
    menu.separator().item(
        PopupMenuItem::new(t.reset_thread_sections)
            .disabled(choices.is_default())
            .on_click(|_, _, cx| {
                prefs::update_thread_sections(cx, |sections| sections.reset_visible())
            }),
    )
}
