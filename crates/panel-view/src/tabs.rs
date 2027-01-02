//! The panel's tabs: the strip of them, as upstream's right panel tab bar
//! (`apps/web/src/components/RightPanelTabs.tsx`), with the "+" after them
//! that adds a surface, and the header row that holds the strip over the
//! panel when the title bar does not.
//!
//! The app says what the strip shows in a [`Strip`], with each tab's name and what
//! the "+" offers, and does what it asks by [`Asks`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::panel::launcher::{self, Offer};
use tern_core::panel::{PanelTab, ToolTab};
use tern_ui::Sends;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::launcher::Launcher;
use crate::text::t;

/// The key context of the panel with its tabs, which every tab sits in, so
/// the panel's shortcuts work wherever its focus is. A terminal's own,
/// deeper in, keeps the keys it binds.
pub const CONTEXT: &str = "RightPanel";

gpui_kit::actions!(
    panel,
    [
        /// Closes the tab that shows, as upstream's `rightPanel.close`
        /// does, and puts the panel away once the last one closes.
        ClosePanelTab
    ]
);

/// What a tab shows of itself besides its icon, which the strip picks by
/// its kind.
pub struct Face {
    /// Its name: the file's, the page's, the terminal's or the tool's.
    pub label: SharedString,
    /// Whether the file it shows has edits not saved yet, marked with a dot
    /// on its icon.
    pub pending: bool,
    /// The whole path of the file it shows, in a tooltip, as a long name is
    /// cut short in the tab. A Files tab that shows a file has one, and
    /// takes the file's icon.
    pub path: Option<SharedString>,
    /// How what it shows is doing, such as a subagent's run, in a tooltip
    /// under its whole name, as the name is cut short in the tab.
    pub status: Option<SharedString>,
    /// A 12px mark in place of the icon of its kind, such as the logo of
    /// the provider that runs a subagent.
    pub logo: Option<AnyElement>,
}

/// What the strip shows.
pub struct Strip {
    /// The panel's tabs in their order, each with what it shows of itself.
    pub tabs: Vec<(PanelTab, Face)>,
    /// The one that shows.
    pub active: Option<PanelTab>,
    pub scroll: TabScroll,
    pub add: AddMenu,
    pub asks: Asks,
}

/// The menu of the "+" after the tabs.
pub struct AddMenu {
    /// What can be added here.
    pub offers: Vec<Offer>,
    pub launcher: Entity<Launcher>,
    pub open: bool,
}

/// What the strip asks of the app.
pub struct Asks {
    turn: Sends<PanelTab>,
    close: Sends<PanelTab>,
    open_menu: Sends<bool>,
}

impl Asks {
    /// `turn` brings a tab forward, `close` closes one as its button asks, and
    /// `open_menu` opens or closes the menu of the "+".
    pub fn new(turn: Sends<PanelTab>, close: Sends<PanelTab>, open_menu: Sends<bool>) -> Self {
        Self {
            turn,
            close,
            open_menu,
        }
    }
}

/// Where the panel's tab strip is scrolled to, and what it last brought
/// into view.
#[derive(Default, Clone)]
pub struct TabScroll {
    handle: ScrollHandle,
    /// The tab that showed when the strip was last drawn.
    shown: Rc<RefCell<Option<PanelTab>>>,
    /// How wide the strip was, and where in it and how wide that tab was.
    place: Rc<Cell<Option<[Pixels; 3]>>>,
}

impl TabScroll {
    /// Scrolls the strip to `active`, the tab that shows and its `place`, when
    /// another one comes to show, as upstream's does. Otherwise it stays where the user scrolled
    /// it.
    fn follow(&self, active: Option<&PanelTab>, place: Option<usize>) {
        if self.shown.borrow().as_ref() == active {
            return;
        }
        self.shown.replace(active.cloned());
        if let Some(index) = place {
            self.handle.scroll_to_item(index);
        }
    }

    /// Goes over the strip, after it, and scrolls to the tab at `active`
    /// again when the strip's width or the tab's place or width changed, such
    /// as by taking a file's name.
    fn watch(&self, active: Option<usize>) -> impl IntoElement + use<> {
        let scroll = self.clone();
        canvas(
            move |_, window, cx| {
                let strip = scroll.handle.bounds();
                let Some((index, tab)) =
                    active.and_then(|index| Some((index, scroll.handle.bounds_for_item(index)?)))
                else {
                    return;
                };
                let place = Some([strip.size.width, tab.left() - strip.left(), tab.size.width]);
                if scroll.place.replace(place) != place {
                    scroll.handle.scroll_to_item(index);
                    // The view that draws the strip takes no change while it is drawn.
                    let view = window.current_view();
                    window.defer(cx, move |_, cx| cx.notify(view));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// The panel with its header row over `content`: the strip and the layout
/// buttons. Without a `header` the title bar holds them instead, over the
/// panel, as upstream's right panel tab bar sits in the top bar's row. The
/// panel is in [`CONTEXT`].
///
/// `focus` holds focus in the panel when nothing in its tab does, as after a
/// press on the tab or once the tab that had it closed, so the panel's
/// shortcuts still reach it.
pub fn with_header(
    header: Option<(Strip, AnyElement)>,
    focus: &FocusHandle,
    content: AnyElement,
    cx: &mut App,
) -> AnyElement {
    v_flex()
        .key_context(CONTEXT)
        .track_focus(focus)
        .size_full()
        .children(header.map(|(tabs, layout_buttons)| {
            h_flex()
                .flex_none()
                .h(px(look::TAB_STRIP_HEIGHT))
                .px_2()
                .gap_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(strip(tabs, cx))
                .child(layout_buttons)
        }))
        .child(div().flex_1().min_h_0().overflow_hidden().child(content))
        .into_any_element()
}

/// The panel's tabs, then upstream's "+" with the tools the panel can add,
/// for the header row or the top bar over the panel.
pub fn strip(shown: Strip, cx: &mut App) -> AnyElement {
    let Strip {
        tabs,
        active,
        scroll,
        add,
        asks,
    } = shown;
    let place = tabs
        .iter()
        .position(|(tab, _)| Some(tab) == active.as_ref());
    scroll.follow(active.as_ref(), place);
    let rendered: Vec<AnyElement> = tabs
        .into_iter()
        .enumerate()
        .map(|(index, (tab, face))| render_tab(index, tab, face, place == Some(index), &asks, cx))
        .collect();
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            h_flex()
                .id("panel-tabs")
                .size_full()
                .gap_1()
                .overflow_x_scroll()
                .track_scroll(&scroll.handle)
                .children(rendered)
                .children(add_tool(add, asks.open_menu, cx)),
        )
        .child(scroll.watch(place))
        .into_any_element()
}

/// Upstream's "+" after the panel's tabs: the launcher as a menu, shown
/// while anything in it can open.
fn add_tool(add: AddMenu, open_menu: Sends<bool>, cx: &mut App) -> Option<AnyElement> {
    let AddMenu {
        offers,
        launcher: menu,
        open,
    } = add;
    if !launcher::any_available(&offers) {
        return None;
    }
    menu.update(cx, |menu, _| menu.set_offers(offers));
    Some(
        Popover::new("add-panel-surface")
            .anchor(Anchor::TopLeft)
            .p_1()
            .open(open)
            .track_focus(&menu.focus_handle(cx))
            .on_open_change(move |open, _, cx| open_menu.send(*open, cx))
            .trigger(
                Button::new("add-panel-tool")
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .icon(Icon::new(IconName::Plus).size_3p5())
                    .tooltip(t(cx).add_panel_tool),
            )
            .content(move |_, _, _| menu.clone())
            .into_any_element(),
    )
}

fn render_tab(
    index: usize,
    tab: PanelTab,
    face: Face,
    active: bool,
    asks: &Asks,
    cx: &mut App,
) -> AnyElement {
    let Face {
        label,
        pending,
        path,
        status,
        logo,
    } = face;
    let named = status.map(|status| (label.clone(), status));
    let icon = logo.unwrap_or_else(|| icon(&tab, path.is_some()).size_3().into_any_element());
    let (turn, close) = (asks.turn.clone(), asks.close.clone());
    let closing = tab.clone();
    let close = Button::new(("close-panel-tab", index))
        .ghost()
        .icon(Icon::new(IconName::Close).size_3())
        .tooltip(t(cx).close)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            close.send(closing.clone(), cx);
        });
    look::pill_tab_with(
        ("panel-tab", index),
        icon,
        label,
        active,
        pending,
        close,
        cx,
    )
    .when_some(path, |this, path| this.live_tooltip(path))
    .when_some(named, |this, (label, status)| {
        this.live_tooltip_element(move |_, cx| {
            v_flex().child(label.clone()).child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(status.clone()),
            )
        })
    })
    .on_click(move |_, _, cx| turn.send(tab.clone(), cx))
    .into_any_element()
}

/// The tab's icon, by its kind. A Files tab that shows a file takes the
/// file's, as upstream's file tab.
fn icon(tab: &PanelTab, shows_file: bool) -> Icon {
    match tab {
        PanelTab::File(_) => IconName::File.into(),
        PanelTab::MacApp => Icon::new(Lucide::AppWindowMac),
        // As the button that opens it.
        PanelTab::DeviceTools => Icon::new(Lucide::SlidersHorizontal),
        PanelTab::Terminal(_) => Icon::new(Lucide::SquareTerminal),
        PanelTab::Preview(_) => Icon::new(Lucide::Globe),
        PanelTab::SideChat(_) => Icon::new(Lucide::MessagesSquare),
        PanelTab::Subagent(_) | PanelTab::NewSubagent => Icon::new(Lucide::Bot),
        PanelTab::Tool(ToolTab::Changes) => IconName::FileText.into(),
        PanelTab::Tool(ToolTab::PullRequest) => Icon::empty().path("icons/git-pull-request.svg"),
        PanelTab::Tool(ToolTab::Docker) => Icon::new(gpui_kit::assets::IconName::Container),
        PanelTab::Tool(ToolTab::Search) => IconName::Search.into(),
        PanelTab::Tool(ToolTab::SourceControl) => Icon::empty().path("icons/git-branch.svg"),
        PanelTab::Files(_) if shows_file => IconName::File.into(),
        PanelTab::Files(_) | PanelTab::Tool(ToolTab::Explorer) => Icon::new(Lucide::Files),
        PanelTab::Tool(ToolTab::Device) | PanelTab::Device { .. } => {
            gpui_kit::assets::IconName::Smartphone.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::h_flex;
    use gpui_kit::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
        StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext, Window,
        div, point, px,
    };

    use super::{PanelTab, TabScroll};

    /// A strip 200px wide of tabs `tab_width` wide.
    struct Strip {
        tabs: Vec<PanelTab>,
        tab_width: Pixels,
        active: usize,
        scroll: TabScroll,
    }

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let shown = self.tabs.get(self.active);
            self.scroll.follow(shown, Some(self.active));
            div()
                .relative()
                .w(px(200.))
                .h(px(20.))
                .child(
                    h_flex()
                        .id("strip")
                        .size_full()
                        .overflow_x_scroll()
                        .track_scroll(&self.scroll.handle)
                        .children(
                            self.tabs
                                .iter()
                                .map(|_| div().flex_none().w(self.tab_width).h(px(20.))),
                        ),
                )
                .child(self.scroll.watch(Some(self.active)))
        }
    }

    fn browser_tab() -> PanelTab {
        PanelTab::Preview(tern_core::Unique::fresh())
    }

    #[gpui_kit::test]
    fn the_strip_scrolls_to_a_tab_only_as_it_comes_to_show(cx: &mut TestAppContext) {
        let (strip, cx) = cx.add_window_view(|_, _| Strip {
            tabs: vec![browser_tab(), browser_tab()],
            tab_width: px(80.),
            active: 0,
            scroll: TabScroll::default(),
        });
        let offset = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            strip.read_with(cx, |strip, _| strip.scroll.handle.offset().x)
        };
        assert_eq!(offset(cx), px(0.));
        // Two tabs open at the end and the last one shows.
        strip.update(cx, |strip, cx| {
            strip.tabs.extend([browser_tab(), browser_tab()]);
            strip.active = 3;
            cx.notify();
        });
        assert_eq!(offset(cx), px(-120.));
        strip.update(cx, |_, cx| cx.notify());
        assert_eq!(offset(cx), px(-120.));
        // The user scrolls back, and a redraw leaves the strip there.
        strip.update(cx, |strip, cx| {
            strip.scroll.handle.set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        assert_eq!(offset(cx), px(0.));
        // A tab half out of view comes in whole.
        strip.update(cx, |strip, cx| {
            strip.active = 2;
            cx.notify();
        });
        assert_eq!(offset(cx), px(-40.));
        // It stays whole as the tabs take longer names.
        strip.update(cx, |strip, cx| {
            strip.tab_width = px(100.);
            cx.notify();
        });
        assert_eq!(offset(cx), px(-100.));
    }
}
