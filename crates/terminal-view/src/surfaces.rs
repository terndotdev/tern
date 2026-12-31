//! The two places a thread's terminal shows: the drawer beside or below the
//! conversation, with a tab for each of the thread's terminals there, and a
//! tab of the panel beside the conversation, under a header with its folder,
//! as upstream's right panel terminal surface.
//!
//! Each is drawn from a value, [`Drawer`] or [`PanelTerminal`], and what its
//! controls ask goes by [`Asks`].

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_terminal::{Label, Tab};
use tern_ui::Sends;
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

/// To show this terminal of the drawer.
pub struct Select(pub String);
/// To end this terminal of the drawer, and to show what takes its place.
pub struct CloseInDrawer(pub String);
/// To start another terminal in the drawer.
pub struct StartInDrawer;
/// To put the drawer away, its terminals still running.
pub struct HideDrawer;
/// To move this terminal of the drawer to a tab of the panel.
pub struct ToPanel(pub String);
/// To start another terminal as a tab of the panel.
pub struct StartInPanel;
/// To move this terminal of the panel to the drawer.
pub struct ToDrawer(pub String);

/// What the controls of the drawer and of a panel terminal can ask for.
#[derive(Clone)]
pub struct Asks {
    select: Sends<Select>,
    close_in_drawer: Sends<CloseInDrawer>,
    start_in_drawer: Sends<StartInDrawer>,
    hide_drawer: Sends<HideDrawer>,
    to_panel: Sends<ToPanel>,
    start_in_panel: Sends<StartInPanel>,
    to_drawer: Sends<ToDrawer>,
}

impl Asks {
    pub fn new(
        select: Sends<Select>,
        close_in_drawer: Sends<CloseInDrawer>,
        start_in_drawer: Sends<StartInDrawer>,
        hide_drawer: Sends<HideDrawer>,
        to_panel: Sends<ToPanel>,
        start_in_panel: Sends<StartInPanel>,
        to_drawer: Sends<ToDrawer>,
    ) -> Self {
        Self {
            select,
            close_in_drawer,
            start_in_drawer,
            hide_drawer,
            to_panel,
            start_in_panel,
            to_drawer,
        }
    }
}

/// The terminal drawer of a thread.
pub struct Drawer {
    /// The terminal that shows.
    pub view: Entity<TerminalView>,
    /// The drawer's terminals.
    pub tabs: Vec<Tab>,
    /// Which of them shows.
    pub active: Option<String>,
    /// Where the tool panel docks, which a terminal moves to as a panel tab.
    pub tools: Side,
    /// The buttons that place and size the drawer.
    pub dock_buttons: AnyElement,
}

/// A terminal that shows as a tab of the panel.
pub struct PanelTerminal {
    pub id: String,
    pub view: Entity<TerminalView>,
    /// The thread's.
    pub folder: String,
    /// Where the drawer docks, which the terminal moves back to.
    pub drawer: Side,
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

/// A strip with a tab for each of the drawer's terminals and its controls, over the
/// one that shows.
pub fn render_drawer(drawer: Drawer, asks: &Asks, cx: &mut App) -> AnyElement {
    let Drawer {
        view,
        tabs,
        active,
        tools,
        dock_buttons,
    } = drawer;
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
                .on_click({
                    let close = asks.close_in_drawer.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        close.send(CloseInDrawer(closing.clone()), cx);
                    }
                });
            look::pill_tab(
                ("terminal-tab", index),
                Icon::new(Lucide::SquareTerminal),
                label,
                index == selected,
                close,
                cx,
            )
            .on_click({
                let select = asks.select.clone();
                move |_, _, cx| select.send(Select(shown.clone()), cx)
            })
            .into_any_element()
        })
        .collect();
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
                .on_click({
                    let to_panel = asks.to_panel.clone();
                    move |_, _, cx| {
                        if let Some(id) = &active {
                            to_panel.send(ToPanel(id.clone()), cx);
                        }
                    }
                }),
        )
        .child(
            Button::new("new-terminal")
                .ghost()
                .small()
                .icon(IconName::Plus)
                .tooltip_with_action(t.new_terminal, &NewTerminal, None)
                .on_click({
                    let start = asks.start_in_drawer.clone();
                    move |_, _, cx| start.send(StartInDrawer, cx)
                }),
        )
        .child(
            Button::new("hide-terminal")
                .ghost()
                .small()
                .icon(IconName::ChevronDown)
                .tooltip_with_action(t.hide_terminal, &ToggleTerminal, None)
                .on_click({
                    let hide = asks.hide_drawer.clone();
                    move |_, _, cx| hide.send(HideDrawer, cx)
                }),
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

/// A header with the thread's folder and the terminal's controls, over the terminal.
pub fn render_panel(terminal: PanelTerminal, asks: &Asks, cx: &mut App) -> AnyElement {
    let PanelTerminal {
        id,
        view,
        folder,
        drawer,
    } = terminal;
    let t = t(cx);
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
                .on_click({
                    let start = asks.start_in_panel.clone();
                    move |_, _, cx| start.send(StartInPanel, cx)
                }),
        )
        .child(
            Button::new("move-terminal-to-drawer")
                .ghost()
                .small()
                .icon(drawer.icon())
                .tooltip(t.terminal_to_drawer)
                .on_click({
                    let to_drawer = asks.to_drawer.clone();
                    move |_, _, cx| to_drawer.send(ToDrawer(id.clone()), cx)
                }),
        );
    v_flex()
        .size_full()
        .bg(cx.theme().background)
        .child(header)
        .child(div().flex_1().min_h_0().child(view))
        .into_any_element()
}
