//! The two places a thread's terminal shows: the drawer beside or below the
//! conversation, with a tab for each of the thread's terminals there, and a
//! tab of the panel beside the conversation, under a header with its folder,
//! as upstream's right panel terminal surface.
//!
//! The workspace keeps which terminals each thread has and their views, and
//! hands them in; what the controls ask of it goes through [`Host`].

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_terminal::{Label, Tab};
use tern_ui::look::{self, Lucide};

use crate::text::t;
use crate::{NewTerminal, TerminalView, ToggleTerminal};

/// Where a surface docks beside the conversation, which the button that
/// moves a terminal there draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Bottom,
}

impl Side {
    fn icon(self) -> Lucide {
        match self {
            Self::Right => Lucide::PanelRight,
            Self::Bottom => Lucide::PanelBottom,
        }
    }
}

/// What the drawer and a panel terminal ask of the workspace that holds
/// the thread's terminals.
pub trait Host: Sized + 'static {
    /// Shows the drawer's terminal `id`.
    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
    /// Ends the drawer's terminal `id` from its tab, and shows what takes
    /// its place.
    fn close_drawer_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
    /// Starts another terminal in the drawer.
    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Puts the drawer away, its terminals still running.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Moves the drawer's terminal `id` to a panel tab.
    fn move_terminal_to_panel(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
    /// Starts another terminal as a panel tab.
    fn open_terminal_in_panel(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Moves the panel's terminal `id` to the drawer.
    fn move_terminal_to_drawer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
}

/// What a terminal's tab says, in the window's language; a terminal the
/// thread no longer has is just "Terminal".
pub fn label(label: Option<&Label>, cx: &App) -> SharedString {
    let t = t(cx);
    match label {
        Some(Label::Numbered(number)) => (t.terminal_n)(*number).into(),
        Some(Label::Named(name)) => name.clone().into(),
        None => t.terminal.into(),
    }
}

/// The drawer: a strip with a tab for each of its terminals and its
/// controls, over the terminal `view` that shows. `tabs` are the drawer's
/// terminals and `active` the one on screen; `tools` is where the tool
/// panel docks, which a terminal moves to as a panel tab; `dock_buttons`
/// place and size the drawer.
pub fn render_drawer<H: Host>(
    view: Entity<TerminalView>,
    tabs: &[Tab],
    active: Option<String>,
    tools: Side,
    dock_buttons: impl IntoElement,
    cx: &mut Context<H>,
) -> AnyElement {
    let t = t(cx);
    let selected = tabs
        .iter()
        .position(|tab| Some(&tab.id) == active.as_ref())
        .unwrap_or_default();
    let strip_tabs: Vec<AnyElement> = tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| {
            let label = label(Some(&tab.label), cx);
            let (closing, shown) = (tab.id.clone(), tab.id.clone());
            let close = Button::new(("close-terminal", index))
                .ghost()
                .icon(Icon::new(IconName::Close).size_3())
                .tooltip(t.close_terminal)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_drawer_terminal(&closing, window, cx);
                }));
            look::pill_tab(
                ("terminal-tab", index),
                Icon::new(Lucide::SquareTerminal),
                label,
                index == selected,
                close,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_terminal(&shown, window, cx);
            }))
            .into_any_element()
        })
        .collect();
    let moving = active;
    let buttons = h_flex()
        .flex_none()
        .gap_1()
        .child(dock_buttons)
        .child(
            Button::new("move-terminal-to-panel")
                .ghost()
                .small()
                .icon(tools.icon())
                .tooltip(t.terminal_to_tools)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(id) = &moving {
                        this.move_terminal_to_panel(id, window, cx);
                    }
                })),
        )
        .child(
            Button::new("new-terminal")
                .ghost()
                .small()
                .icon(IconName::Plus)
                .tooltip_with_action(t.new_terminal, &NewTerminal, None)
                .on_click(cx.listener(|this, _, window, cx| this.new_terminal(window, cx))),
        )
        .child(
            Button::new("hide-terminal")
                .ghost()
                .small()
                .icon(IconName::ChevronDown)
                .tooltip_with_action(t.hide_terminal, &ToggleTerminal, None)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
        )
        .into_any_element();
    let strip = look::tab_strip("terminal-tabs", strip_tabs, Some(buttons), cx);
    v_flex()
        .size_full()
        .bg(cx.theme().background)
        .child(strip)
        .child(div().flex_1().min_h_0().child(view))
        .into_any_element()
}

/// A panel tab of terminal `id`: a header with the thread's `folder` and
/// its controls, over its `view`. `drawer` is where the terminal drawer
/// docks, which the terminal moves back to.
pub fn render_panel<H: Host>(
    id: &str,
    view: Entity<TerminalView>,
    folder: String,
    drawer: Side,
    cx: &mut Context<H>,
) -> AnyElement {
    let t = t(cx);
    let moving = id.to_owned();
    let theme = cx.theme();
    let header = look::panel_header(cx)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(folder),
        )
        .child(
            Button::new("new-panel-terminal")
                .ghost()
                .small()
                .icon(IconName::Plus)
                .tooltip(t.new_terminal)
                .on_click(
                    cx.listener(|this, _, window, cx| this.open_terminal_in_panel(window, cx)),
                ),
        )
        .child(
            Button::new("move-terminal-to-drawer")
                .ghost()
                .small()
                .icon(drawer.icon())
                .tooltip(t.terminal_to_drawer)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.move_terminal_to_drawer(&moving, window, cx)
                })),
        );
    v_flex()
        .size_full()
        .bg(cx.theme().background)
        .child(header)
        .child(div().flex_1().min_h_0().child(view))
        .into_any_element()
}
