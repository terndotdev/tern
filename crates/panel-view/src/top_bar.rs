//! The window's top bar, beside the traffic lights, as upstream's
//! (`WorkspacePageHeader`): the app and its sidebar toggle, what the main
//! view shows, and the panel buttons. While the right panel shows wide enough
//! beside the conversation, the bar holds its tabs too, as upstream's right
//! panel tab bar sits in the top bar's row.
//!
//! The app says what the bar shows in a [`TopBar`] and does what its buttons ask by
//! [`Asks`].

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::Sends;
use tern_ui::look::{self, Lucide, TOP_BAR_HEIGHT};

use crate::tabs::{self, Strip};
use crate::text::t;

/// Where the bar's content starts in full screen, from the window's left
/// edge: the sidebar toggle then lines up with the sidebar's search icon.
const FULL_SCREEN_START: f32 = 11.;

/// The room gpui-kit's title bar keeps before its leading region's content
/// in full screen on macOS (0.75rem), where the traffic lights hide. Other
/// times the bar keeps the room the window's edge needs itself: the traffic
/// lights, or the window controls on Linux and Windows.
const FULL_SCREEN_ROOM: f32 = 12.;

/// The size of the bar's text, the app's name and the breadcrumb: upstream's
/// `text-sm`.
const BAR_TEXT: Rems = Rems(0.875);

/// What the bar shows.
pub struct TopBar {
    /// The application menu on desktops without a native menu bar.
    pub menu: Option<AnyElement>,
    pub sidebar: Sidebar,
    pub place: Place,
    pub panel: Panel,
    /// The buttons of the thread's tools. `None` on a page that lists pull
    /// requests or issues, which has the panel's button only.
    pub tools: Option<Tools>,
    /// Whether the workspace tools are locked on the start screen.
    pub locked: bool,
    pub may_close: MayClose,
    pub asks: Asks,
}

/// Whether the window may close now, when the bar's own close button asks. The app
/// closes it later itself when it may not. The answer cannot wait for the update to end,
/// so this is no [`Sends`].
pub type MayClose = Rc<dyn Fn(&mut App) -> bool>;

/// The user shows or hides the sidebar.
pub struct ToggleSidebar;
/// The user shows or puts away the terminal drawer.
pub struct ToggleTerminal;
/// The user shows or puts away the Changes tab.
pub struct ToggleChanges;
/// The user puts the panel away or brings it back with its tabs.
pub struct TogglePanel;

/// What the bar asks of the app, besides the panel's tabs.
pub struct Asks {
    sidebar: Sends<ToggleSidebar>,
    terminal: Sends<ToggleTerminal>,
    changes: Sends<ToggleChanges>,
    panel: Sends<TogglePanel>,
}

impl Asks {
    pub fn new(
        sidebar: Sends<ToggleSidebar>,
        terminal: Sends<ToggleTerminal>,
        changes: Sends<ToggleChanges>,
        panel: Sends<TogglePanel>,
    ) -> Self {
        Self {
            sidebar,
            terminal,
            changes,
            panel,
        }
    }
}

/// The sidebar below the bar's left part.
pub struct Sidebar {
    /// How wide it is, or `None` while it is hidden.
    pub width: Option<Pixels>,
    /// The tooltip of the button that shows and hides it.
    pub toggle: &'static str,
    /// The buttons that go between what it lists, at the end of the bar's part
    /// over it.
    pub tabs: Option<AnyElement>,
}

/// What the main view shows, as upstream's breadcrumb.
#[derive(Default)]
pub struct Place {
    pub project: Option<Project>,
    /// The thread's title, or a new thread's.
    pub title: Option<SharedString>,
    /// The mark of the thread's pull request, after its title.
    pub mark: Option<AnyElement>,
    /// The buttons that act on the thread, before the panel buttons.
    pub controls: Option<AnyElement>,
}

pub struct Project {
    pub name: SharedString,
    /// Its badge, which the bar gives its size.
    pub badge: Div,
}

/// The panel beside the conversation or below it.
pub struct Panel {
    /// The bar's part over it, while the bar holds its tabs.
    pub tabs: Option<PanelTabs>,
    /// Whether it is docked below the conversation.
    pub at_bottom: bool,
    pub open: bool,
    /// Whether its button does nothing, with no tab to bring back.
    pub disabled: bool,
}

/// The panel's tabs in the bar.
pub struct PanelTabs {
    /// How wide the panel is.
    pub width: Pixels,
    pub strip: Strip,
    /// The buttons after the strip that move the panel and change its size.
    pub layout_buttons: Option<AnyElement>,
}

/// The buttons that show and hide the thread's tools.
pub struct Tools {
    /// The thread panel's button, with its popover.
    pub thread_panel: AnyElement,
    /// The terminal drawer's button.
    pub terminal: Tool,
    /// The Changes tab's button.
    pub changes: Tool,
}

pub struct Tool {
    pub tooltip: &'static str,
    /// The action whose shortcut the tooltip shows.
    pub action: Box<dyn Action>,
    pub open: bool,
    pub disabled: bool,
}

fn bar(may_close: MayClose) -> TitleBar {
    // The Linux close button otherwise removes the window without
    // asking the native close handler to flush pending file edits.
    TitleBar::new()
        .h(px(TOP_BAR_HEIGHT))
        .on_close_window(move |_, window, cx| {
            if may_close(cx) {
                window.remove_window();
            }
        })
}

/// The bar's left part, over a column `shown` or not. The column below draws
/// its border inside its width, at the end of this part.
fn left_part(shown: bool, cx: &App) -> Div {
    h_flex().size_full().when(shown, |this| {
        this.border_r_1().border_color(cx.theme().border)
    })
}

/// The bar over a page that has a column of its own below, `column` wide, and
/// no thread, such as the settings page. Keep the application menu in place.
pub fn over_page(
    column: Pixels,
    menu: Option<AnyElement>,
    may_close: MayClose,
    cx: &App,
) -> AnyElement {
    bar(may_close)
        .leading(column, left_part(true, cx).children(menu))
        .into_any_element()
}

/// The window's top bar, in place of the system title bar: the app and
/// its sidebar controls beside the traffic lights, then what the main
/// view shows, with its settings.
///
/// While the right panel shows, the bar's part over it holds the
/// panel's tabs and the panel buttons.
pub fn top_bar(shown: TopBar, window: &Window, cx: &mut App) -> AnyElement {
    let TopBar {
        menu,
        sidebar,
        place,
        panel,
        tools,
        locked,
        may_close,
        asks,
    } = shown;
    let Asks {
        sidebar: toggle_sidebar,
        terminal,
        changes,
        panel: toggle_panel,
    } = asks;
    let Panel {
        tabs: panel_tabs,
        at_bottom,
        open,
        disabled,
    } = panel;
    // The bar's left part is as wide as the column below it, and
    // gpui-kit keeps the room for the traffic lights or the window
    // controls inside it. In full screen on macOS its first item moves to
    // where the sidebar's search icon is, from where gpui-kit starts it.
    // Only that item moves, so the part's border stays over the column's.
    let shift = if cfg!(target_os = "macos") && window.is_fullscreen() {
        px(FULL_SCREEN_START - FULL_SCREEN_ROOM)
    } else {
        px(0.)
    };
    // The name and the breadcrumb rise together, so they share a
    // baseline.
    let rise = letter_rise(window, cx);
    let panel_icon = match (at_bottom, open) {
        (false, false) => Lucide::PanelRightOpen,
        (false, true) => Lucide::PanelRightClose,
        (true, _) => Lucide::PanelBottom,
    };
    let panel_tooltip = if open {
        t(cx).hide_right_panel
    } else {
        t(cx).show_right_panel
    };
    let panel_toggle = look::icon_button("toggle-right-panel", panel_icon, panel_tooltip)
        .debug_selector(|| "toggle-right-panel".into())
        .size(px(BAR_BUTTON))
        .selected(open)
        .disabled(disabled || locked)
        .on_click(move |_, _, cx| toggle_panel.send(TogglePanel, cx));
    let panel_toggles = h_flex()
        .flex_none()
        .gap_1()
        .children(
            tools
                .map(|tools| tool_toggles(tools, terminal, changes, locked))
                .into_iter()
                .flatten(),
        )
        .child(panel_toggle);
    // Over the right panel, the bar's part as wide as the panel holds its
    // tabs, with the window controls that gpui-kit keeps at that end.
    let (middle_toggles, panel_part) = if let Some(PanelTabs {
        width,
        strip,
        layout_buttons,
    }) = panel_tabs
    {
        let part = h_flex()
            // Win32 must hit the tabs and buttons before the caption behind them.
            .when(cfg!(windows), |this| this.occlude())
            .size_full()
            .pl_2()
            .pr_2()
            .gap_1()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(tabs::strip(strip, cx))
            .children(layout_buttons)
            .child(panel_toggles);
        (None, Some((width, part)))
    } else {
        (Some(panel_toggles), None)
    };
    let crumbs = place.project.is_some() && place.title.is_some();
    let theme = cx.theme();
    // The left part lines up with the sidebar below it, or fits its
    // buttons while the sidebar is hidden.
    let left = left_part(sidebar.width.is_some(), cx)
        .gap_1()
        .pr_2()
        .children(menu)
        .child(
            h_flex().when(cfg!(windows), |this| this.occlude()).child(
                look::icon_button(
                    "toggle-sidebar",
                    if sidebar.width.is_none() {
                        Lucide::PanelLeftOpen
                    } else {
                        Lucide::PanelLeftClose
                    },
                    sidebar.toggle,
                )
                .ml(shift)
                .disabled(locked)
                .on_click(move |_, _, cx| toggle_sidebar.send(ToggleSidebar, cx)),
            ),
        )
        .child(
            div()
                .relative()
                .top(-rise)
                .text_size(BAR_TEXT)
                .font_semibold()
                .child("tern"),
        )
        .child(div().flex_1())
        .children(sidebar.tabs.map(|tabs| {
            // As with the button that hides the sidebar.
            div()
                .flex_none()
                .when(cfg!(windows), |this| this.occlude())
                .child(tabs)
        }));
    // Upstream's breadcrumb: the project's badge and name in muted text,
    // a slash, then the thread's title, all 14px; then 28px ghost icon
    // buttons for what acts on it and for the panels. Only its text rises
    // to the name's baseline; the badge stays centered as an icon.
    bar(may_close)
        .leading(sidebar.width, left)
        .child(
            h_flex().size_full().child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl_3()
                    .pr_2()
                    .gap_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_3()
                            .text_size(BAR_TEXT)
                            .font_medium()
                            .children(place.project.map(|project| {
                                h_flex()
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .gap_1p5()
                                    .text_color(theme.muted_foreground)
                                    .child(project.badge.size(px(14.)))
                                    .child(
                                        div()
                                            .relative()
                                            .top(-rise)
                                            .min_w_0()
                                            .truncate()
                                            .child(project.name),
                                    )
                            }))
                            .when(crumbs, |this| {
                                this.child(
                                    div()
                                        .relative()
                                        .top(-rise)
                                        .flex_none()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(theme.muted_foreground)
                                        .child("/"),
                                )
                            })
                            .child(
                                div()
                                    .relative()
                                    .top(-rise)
                                    .min_w_0()
                                    .max_w(px(TITLE_WIDTH))
                                    .truncate()
                                    .children(place.title),
                            )
                            .children(place.mark),
                    )
                    .child(
                        h_flex()
                            .when(cfg!(windows), |this| this.occlude())
                            .flex_none()
                            .gap_1()
                            .children(place.controls)
                            .children(middle_toggles),
                    ),
            ),
        )
        .when_some(panel_part, |this, (width, part)| this.trailing(width, part))
        .into_any_element()
}

/// The buttons of the thread's tools before the panel's own: the thread panel, the
/// terminal drawer, and the Changes tab as Cmd-D toggles it.
fn tool_toggles(
    tools: Tools,
    toggle_terminal: Sends<ToggleTerminal>,
    toggle_changes: Sends<ToggleChanges>,
    locked: bool,
) -> [AnyElement; 3] {
    let Tools {
        thread_panel,
        terminal,
        changes,
    } = tools;
    let toggle = |id, icon, tool: Tool| {
        Button::new(id)
            .ghost()
            .small()
            .size(px(BAR_BUTTON))
            .icon(icon)
            .selected(tool.open)
            .disabled(tool.disabled || locked)
            .tooltip_with_action(tool.tooltip, &*tool.action, None)
    };
    [
        thread_panel,
        toggle("toggle-terminal", Lucide::SquareTerminal, terminal)
            .on_click(move |_, _, cx| toggle_terminal.send(ToggleTerminal, cx))
            .into_any_element(),
        toggle("toggle-changes", Lucide::FileDiff, changes)
            .on_click(move |_, _, cx| toggle_changes.send(ToggleChanges, cx))
            .into_any_element(),
    ]
}

/// How far the bar's text rises from the middle of its line, so that its
/// lowercase letters, not its line box, look centered with the window buttons
/// and the sidebar toggle beside it.
///
/// A line places its text by the font's ascent and descent, which leaves the
/// middle of the x-height `(ascent - descent - x-height) / 2` below the
/// middle of the line: about 1.6px for the 14px system font on macOS, and a
/// different amount for each platform's UI font, so it is read from the font
/// rather than written down. A font that gives no x-height keeps its line
/// centered.
fn letter_rise(window: &Window, cx: &App) -> Pixels {
    let text = window.text_system();
    let size = BAR_TEXT.to_pixels(window.rem_size());
    let name = text.resolve_font(&Font {
        weight: FontWeight::SEMIBOLD,
        ..font(cx.theme().font_family.clone())
    });
    let x_height = text.x_height(name, size);
    if x_height <= px(0.) {
        return px(0.);
    }
    // Platforms give the descent as a distance below the baseline, negative.
    let descent = text.descent(name, size).abs();
    // gpui-kit centers the bar's content above the bar's bottom border, so
    // half a border higher than the traffic lights, which sit in the middle
    // of the whole bar. Rising half a border less puts the letters between
    // the two, within a device pixel of both on a 2x screen.
    (text.ascent(name, size) - descent - x_height - px(BAR_BORDER)) / 2.
}

/// Where macOS draws the traffic lights in the window, as upstream's
/// desktop app places them: 16px in, centered in the top bar (the buttons
/// are 14px across).
pub const TRAFFIC_LIGHT_POSITION: (f32, f32) = (16., TOP_BAR_HEIGHT / 2. - 7.);

/// The bottom border gpui-kit's title bar draws inside its height.
const BAR_BORDER: f32 = 1.;

/// The top bar's icon buttons, upstream's `size-7`.
pub const BAR_BUTTON: f32 = 28.;

/// The widest the thread's title gets, leaving room for where it is.
const TITLE_WIDTH: f32 = 420.;
