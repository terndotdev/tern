//! The thread panel's card: the thread's session in one card, as upstream's
//! `ThreadDetailsPanel` holds it. The top bar's button opens it as a
//! popover under the button; its pin keeps it beside the conversation, in
//! the conversation's top right corner, where there is room for both. Its
//! sections fold to one line that sums them up.
//!
//! The view that holds the card, the workspace, reaches it through
//! [`Host`]: where the card shows, the sections' rows, and what the
//! controls ask of it. Whether the panel is open stays with the host, and
//! [`crate::hover`] closes the popover as the pointer leaves it.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_thread_panel::card::{CARD_WIDTH, GAP, PanelFlags, heading_summary};
use tern_thread_panel::sections::{Section, SectionChoices};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::hover::{self, Hover};
use crate::text::t;

/// What the workspace gives the card and what the card asks of it.
pub trait Host: Sized + 'static {
    /// The size of the top bar's buttons, the panel's among them.
    const BUTTON_SIZE: f32;
    /// The action that opens and closes the panel, whose shortcut the
    /// button's tooltip shows.
    fn toggle_action() -> Box<dyn Action>;
    /// What decides where the card shows now.
    fn panel_flags(&self, cx: &App) -> PanelFlags;
    /// The conversation's bounds, where the pinned card sits.
    fn panel_area(&self) -> Bounds<Pixels>;
    /// The card's focus and what the popover waits for before it closes.
    fn panel_hover(&self) -> &Hover;
    fn panel_hover_mut(&mut self) -> &mut Hover;
    /// The sections that show and have something to show, in order, each
    /// with its rows and the summary its heading carries when it has one.
    fn panel_sections(&self, cx: &mut Context<Self>) -> Vec<(Section, Option<String>, AnyElement)>;
    /// A description that follows the folded summary, if it needs one.
    fn summary_tooltip(&self, _section: Section, _cx: &App) -> Option<String> {
        None
    }
    /// Opens or closes the panel, as the button does.
    fn toggle_panel(&mut self, cx: &mut Context<Self>);
    /// Opens or closes the panel, as the popover asks.
    fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>);
    /// Turns the pin on or off.
    fn set_panel_pinned(&mut self, pinned: bool, cx: &mut Context<Self>);
    /// Which sections the user showed, hid and folded.
    fn section_choices(cx: &App) -> SectionChoices;
    /// Changes which sections the user showed, hid and folded.
    fn update_section_choices(cx: &mut App, change: impl FnOnce(&mut SectionChoices));
}

/// The top bar's button, upstream's `PanelLayoutControls` toggle. While
/// the card is not pinned beside the conversation, it anchors the popover.
pub fn button<H: Host>(host: &H, cx: &mut Context<H>) -> AnyElement {
    let t = t(cx);
    let flags = host.panel_flags(cx);
    let available = flags.available;
    let button = Button::new("toggle-thread-panel")
        .ghost()
        .small()
        .size(px(H::BUTTON_SIZE))
        .icon(Lucide::SquareMenu)
        .selected(flags.open && available)
        .disabled(!available)
        .tooltip_with_action(t.thread_panel, H::toggle_action().as_ref(), None);
    if flags.pinned_here() || !available {
        return button
            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(cx)))
            .into_any_element();
    }
    let workspace = cx.weak_entity();
    let changed = workspace.clone();
    let transient = flags.transient();
    let trigger_bounds = Rc::new(Cell::new(Bounds::default()));
    let measure_trigger = trigger_bounds.clone();
    let popover = Popover::new("thread-panel")
        .anchor(Anchor::TopRight)
        .open(flags.popover_open())
        .on_open_change(move |open, _, cx| {
            let _ = changed.update(cx, |this, cx| this.set_panel_open(*open, cx));
        })
        .trigger(button)
        .track_focus(&host.panel_hover().focus)
        .p_0()
        .rounded(px(look::RADIUS_XL))
        .content(move |_, window, cx| {
            workspace
                .update(cx, |this, cx| {
                    div()
                        .relative()
                        .track_focus(&this.panel_hover().focus)
                        .child(card(this, true, window, cx))
                        .when(transient, |card| {
                            card.child(pointer_listener(trigger_bounds.clone(), cx))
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

fn pointer_listener<H: Host>(
    trigger: Rc<Cell<Bounds<Pixels>>>,
    cx: &Context<H>,
) -> impl IntoElement {
    // Use actual pointer events. A redraw after window exit can still see
    // the last pointer coordinates on the card.
    let on_move = cx.listener(move |this, inside: &bool, window, cx| {
        if *inside {
            this.panel_hover_mut().cancel();
        } else {
            hover::schedule_dismissal(this, window, cx);
        }
    });
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && window.is_window_active() {
                    let inside =
                        bounds.contains(&event.position) || trigger.get().contains(&event.position);
                    on_move(&inside, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// The card pinned in the conversation's top right corner, when it shows
/// there.
pub fn pinned_card<H: Host>(
    host: &H,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    if !host.panel_flags(cx).pinned_here() {
        return None;
    }
    let theme = cx.theme();
    let card = div()
        .debug_selector(|| "pinned-thread-panel".into())
        .absolute()
        .top(px(GAP))
        .right(px(GAP))
        // The conversation's list goes on under it.
        .occlude()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .rounded(px(look::RADIUS_XL))
        .shadow_lg()
        .overflow_hidden()
        .child(self::card(host, false, window, cx));
    Some(card.into_any_element())
}

/// The card's header and its sections.
fn card<H: Host>(host: &H, popover: bool, window: &mut Window, cx: &mut Context<H>) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let (border, muted) = (theme.border, theme.muted_foreground);
    let viewport = f32::from(window.viewport_size().height);
    let area = f32::from(host.panel_area().size.height);
    // Upstream's popover stops 6.5rem short of the window; the pinned
    // card keeps its gap above and below in the conversation.
    let max_height = if popover || area == 0. {
        viewport - 104.
    } else {
        area - 2. * GAP
    };
    let pinned = host.panel_flags(cx).pinned;
    let pin_tooltip = if pinned {
        t.unpin_thread_panel
    } else {
        t.pin_thread_panel
    };
    let header = h_flex()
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
                .on_click(cx.listener(move |this, _, _, cx| this.set_panel_pinned(!pinned, cx))),
        )
        .child(
            look::icon_button(
                "thread-panel-items",
                IconName::Ellipsis,
                t.choose_thread_sections,
            )
            .dropdown_menu(|menu, _, cx| sections_menu::<H>(menu, cx)),
        );
    let sections = host.panel_sections(cx);
    let body =
        if sections.is_empty() {
            div()
                .p_4()
                .text_xs()
                .text_color(muted)
                .child(t.thread_panel_empty)
                .into_any_element()
        } else {
            let folded = H::section_choices(cx);
            v_flex()
                .px(px(6.))
                .pt_1()
                .pb(px(6.))
                .children(sections.into_iter().enumerate().map(
                    |(index, (section, summary, body))| {
                        let is_folded = folded.is_folded(section);
                        let tooltip = is_folded
                            .then(|| host.summary_tooltip(section, cx))
                            .flatten();
                        render_section::<H>(
                            section,
                            summary,
                            body,
                            is_folded,
                            index > 0,
                            tooltip,
                            cx,
                        )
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

/// A section: its heading, which folds it, and its rows below unless
/// folded. The heading carries the summary where [`heading_summary`] lets it.
fn render_section<H: Host>(
    section: Section,
    summary: Option<String>,
    body: AnyElement,
    folded: bool,
    divided: bool,
    tooltip: Option<String>,
    cx: &App,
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
        .when_some(tooltip, |heading, tooltip| heading.live_tooltip(tooltip))
        .on_click(move |_, _, cx| {
            H::update_section_choices(cx, |sections| sections.set_folded(section, !folded))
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

/// A row of the card, upstream's panel row: 32px, its 16px icon in muted
/// text unless it has a color of its own, then its label in 13px medium text
/// at 80%. Whatever follows sits at its end.
pub fn row(icon: Icon, label: impl IntoElement, cx: &App) -> Div {
    look::thread_panel_icon_row(icon, label, cx)
}

/// Muted text at a row's end.
pub fn end_text(text: SharedString, color: Hsla) -> impl IntoElement {
    look::thread_panel_end_text(text, color)
}

fn section_title(section: Section, cx: &App) -> &'static str {
    let t = t(cx);
    match section {
        Section::Workspace => t.section_workspace,
        Section::Resources => t.section_resources,
        Section::Git => t.section_git,
        Section::Automations => t.section_automations,
        Section::Workflows => t.section_workflows,
        Section::Agents => t.section_agents,
        Section::Tasks => t.section_tasks,
        Section::Limits => t.usage_limits,
        Section::Context => t.section_context,
    }
}

/// The ⋯ menu: a checked item per section, as upstream's
/// `ThreadDetailsItemsMenu`, and going back to the default.
fn sections_menu<H: Host>(menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let choices = H::section_choices(cx);
    let t = t(cx);
    let menu = Section::ALL.into_iter().fold(menu, |menu, section| {
        let visible = choices.is_visible(section);
        menu.item(
            PopupMenuItem::new(section_title(section, cx))
                .checked(visible)
                .on_click(move |_, _, cx| {
                    H::update_section_choices(cx, |sections| {
                        sections.set_visible(section, !visible)
                    })
                }),
        )
    });
    menu.separator().item(
        PopupMenuItem::new(t.reset_thread_sections)
            .disabled(choices.is_default())
            .on_click(|_, _, cx| {
                H::update_section_choices(cx, |sections| sections.reset_visible())
            }),
    )
}
