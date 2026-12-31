//! The thread panel's card: the thread's session in one card, as upstream's
//! `ThreadDetailsPanel` holds it. The top bar's button opens it as a
//! popover under the button; its pin keeps it beside the conversation, in
//! the conversation's top right corner, where there is room for both. Its
//! sections fold to one line that sums them up.
//!
//! The app holds a [`Card`], which has the popover's focus and closes it as the
//! pointer leaves it ([`crate::hover`]). It says where the card shows, gives the
//! sections their rows and does what the controls ask by [`Asks`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_thread_panel::card::{CARD_WIDTH, GAP, PanelFlags, heading_summary};
use tern_thread_panel::sections::{Choice, Section, SectionChoices};
use tern_ui::Sends;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::hover::Hover;
use crate::text::t;

/// The user opens or closes the panel by its button.
pub struct Toggle;
/// The popover opens or closes, as by a click beside it.
pub struct Opened(pub bool);
/// The pointer left the popover a moment ago and nothing in it holds it open.
pub struct Left;
/// The user turns the pin on or off.
pub struct Pin(pub bool);

/// What the card asks of the app.
pub struct Asks {
    toggle: Sends<Toggle>,
    opened: Sends<Opened>,
    pub(crate) left: Sends<Left>,
    pin: Sends<Pin>,
    choose: Sends<Choice>,
}

impl Asks {
    pub fn new(
        toggle: Sends<Toggle>,
        opened: Sends<Opened>,
        left: Sends<Left>,
        pin: Sends<Pin>,
        choose: Sends<Choice>,
    ) -> Self {
        Self {
            toggle,
            opened,
            left,
            pin,
            choose,
        }
    }
}

/// A section that has something to show.
pub struct Filled {
    pub section: Section,
    /// What its heading says of it, when it has one.
    pub summary: Option<String>,
    /// What there is to say of the summary where the section is folded to it.
    pub summary_tooltip: Option<String>,
    pub rows: AnyElement,
}

/// What the card shows: the sections in order, and what the user chose about them.
pub struct Content {
    pub sections: Vec<Filled>,
    pub choices: SectionChoices,
}

/// The card as the app holds it, for as long as the window is there.
pub struct Card {
    pub(crate) hover: Hover,
    pub(crate) flags: PanelFlags,
    pub(crate) asks: Asks,
}

impl Card {
    pub fn new(asks: Asks, cx: &mut App) -> Self {
        Self {
            hover: Hover::new(cx),
            flags: PanelFlags::NOTHING,
            asks,
        }
    }

    /// Says where the card shows as the window is drawn, which draws it with it.
    pub fn show(&mut self, flags: PanelFlags) {
        self.flags = flags;
    }
}

/// The top bar's button, upstream's `PanelLayoutControls` toggle, `size` pixels wide, whose
/// tooltip shows the shortcut of `action`. While the card is not pinned beside the
/// conversation, it anchors the popover, which shows what `content` gives.
pub fn button(
    card: &Entity<Card>,
    size: f32,
    action: &dyn Action,
    content: impl Fn(&mut App) -> Option<Content> + 'static,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let Card { hover, flags, asks } = card.read(cx);
    let flags = *flags;
    let available = flags.available;
    let button = Button::new("toggle-thread-panel")
        .ghost()
        .small()
        .size(px(size))
        .icon(Lucide::SquareMenu)
        .selected(flags.open && available)
        .disabled(!available)
        .tooltip_with_action(t.thread_panel, action, None);
    if flags.pinned_here() || !available {
        let toggle = asks.toggle.clone();
        return button
            .on_click(move |_, _, cx| toggle.send(Toggle, cx))
            .into_any_element();
    }
    let transient = flags.transient();
    let trigger_bounds = Rc::new(Cell::new(Bounds::default()));
    let measure_trigger = trigger_bounds.clone();
    let (focus, opened) = (hover.focus.clone(), asks.opened.clone());
    let card = card.clone();
    let popover = Popover::new("thread-panel")
        .anchor(Anchor::TopRight)
        .open(flags.popover_open())
        .on_open_change(move |open, _, cx| opened.send(Opened(*open), cx))
        .trigger(button)
        .track_focus(&focus)
        .p_0()
        .rounded(px(look::RADIUS_XL))
        .content(move |_, window, cx| {
            let Some(content) = content(cx) else {
                return div();
            };
            div()
                .relative()
                .track_focus(&focus)
                .child(render_card(card.read(cx), content, None, window, cx))
                .when(transient, |shown| {
                    shown.child(pointer_listener(card.clone(), trigger_bounds.clone()))
                })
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

fn pointer_listener(card: Entity<Card>, trigger: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    // Use actual pointer events. A redraw after window exit can still see
    // the last pointer coordinates on the card.
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && window.is_window_active() {
                    let inside =
                        bounds.contains(&event.position) || trigger.get().contains(&event.position);
                    card.update(cx, |card, cx| match inside {
                        true => card.stay(),
                        false => card.leave(window, cx),
                    });
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// The card pinned in the top right corner of the conversation, which is `height` pixels
/// high or 0 before it is laid out. The app draws it only where it shows there
/// ([`PanelFlags::pinned_here`]).
pub fn pinned_card(
    card: &Entity<Card>,
    content: Content,
    height: f32,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let height = Some(height).filter(|height| *height != 0.);
    let shown = render_card(card.read(cx), content, height, window, cx);
    let theme = cx.theme();
    div()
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
        .child(shown)
        .into_any_element()
}

/// The card's header and its sections, in a conversation this high or as a popover.
fn render_card(
    card: &Card,
    content: Content,
    conversation: Option<f32>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let (border, muted) = (theme.border, theme.muted_foreground);
    // Upstream's popover stops 6.5rem short of the window; the pinned
    // card keeps its gap above and below in the conversation.
    let max_height = match conversation {
        Some(height) => height - 2. * GAP,
        None => f32::from(window.viewport_size().height) - 104.,
    };
    let (asks, pinned) = (&card.asks, card.flags.pinned);
    let pin_tooltip = if pinned {
        t.unpin_thread_panel
    } else {
        t.pin_thread_panel
    };
    let Content { sections, choices } = content;
    let (pin, choose) = (asks.pin.clone(), asks.choose.clone());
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
                .on_click(move |_, _, cx| pin.send(Pin(!pinned), cx)),
        )
        .child(
            look::icon_button(
                "thread-panel-items",
                IconName::Ellipsis,
                t.choose_thread_sections,
            )
            .dropdown_menu({
                let choices = choices.clone();
                move |menu, _, cx| sections_menu(menu, &choices, &choose, cx)
            }),
        );
    let body = if sections.is_empty() {
        div()
            .p_4()
            .text_xs()
            .text_color(muted)
            .child(t.thread_panel_empty)
            .into_any_element()
    } else {
        v_flex()
            .px(px(6.))
            .pt_1()
            .pb(px(6.))
            .children(sections.into_iter().enumerate().map(|(index, filled)| {
                let folded = choices.is_folded(filled.section);
                render_section(filled, folded, index > 0, &asks.choose, cx)
            }))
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
fn render_section(
    filled: Filled,
    folded: bool,
    divided: bool,
    choose: &Sends<Choice>,
    cx: &App,
) -> AnyElement {
    let Filled {
        section,
        summary,
        summary_tooltip,
        rows,
    } = filled;
    let tooltip = summary_tooltip.filter(|_| folded);
    let choose = choose.clone();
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
        .on_click(move |_, _, cx| choose.send(Choice::Folded(section, !folded), cx));
    v_flex()
        .pt_0p5()
        .pb_1()
        .when(divided, |this| {
            this.border_t_1().border_color(border).pt_1()
        })
        .when(show_heading, |this| this.child(heading))
        .when(!folded, |this| this.child(rows))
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
fn sections_menu(
    menu: PopupMenu,
    choices: &SectionChoices,
    choose: &Sends<Choice>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let menu = Section::ALL.into_iter().fold(menu, |menu, section| {
        let visible = choices.is_visible(section);
        let choose = choose.clone();
        menu.item(
            PopupMenuItem::new(section_title(section, cx))
                .checked(visible)
                .on_click(move |_, _, cx| choose.send(Choice::Visible(section, !visible), cx)),
        )
    });
    let choose = choose.clone();
    menu.separator().item(
        PopupMenuItem::new(t.reset_thread_sections)
            .disabled(choices.is_default())
            .on_click(move |_, _, cx| choose.send(Choice::Reset, cx)),
    )
}
