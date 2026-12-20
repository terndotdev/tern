//! The panel's tabs: the strip of them, as upstream's right panel tab bar
//! (`apps/web/src/components/RightPanelTabs.tsx`), with the "+" after them
//! that adds a surface, and the header row that holds the strip over the
//! panel when the title bar does not.
//!
//! The workspace keeps the panel's tabs and what each shows, and reaches
//! the strip through [`Host`]: the tabs, each one's name, closing one, what
//! the "+" offers and the layout buttons after the strip.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::panel::launcher::{self, Offer};
use tern_core::panel::{PanelTab, Tabs, ToolTab};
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

/// What the workspace gives the strip.
pub trait Host: Sized + 'static {
    /// The tabs of the panel on screen, and which shows.
    fn panel_tabs(&self) -> &Tabs;
    /// Brings `tab` forward.
    fn activate_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>);
    /// Closes `tab`, as its close button asks.
    fn close_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>);
    /// Where the strip is scrolled to.
    fn tab_scroll(&self) -> &TabScroll;
    /// What `tab` shows of itself.
    fn tab_face(&self, tab: &PanelTab, cx: &App) -> Face;
    /// What the "+" offers here.
    fn launcher_offers(&self, cx: &App) -> Vec<Offer>;
    /// The launcher the "+" shows as its menu.
    fn add_menu(&self) -> &Entity<Launcher>;
    /// Whether the "+" menu is open.
    fn add_menu_open(&self) -> bool;
    fn set_add_menu_open(&mut self, open: bool);
    /// The buttons after the strip that move the panel and change its size.
    fn layout_buttons(&self, cx: &mut Context<Self>) -> AnyElement;
    /// Holds focus in the panel when nothing in its tab does, as after a
    /// press on the tab or once the tab that had it closed, so the panel's
    /// shortcuts still reach it.
    fn panel_focus(&self) -> &FocusHandle;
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
    /// Scrolls the strip to the tab that shows when another one comes to
    /// show, as upstream's does. Otherwise it stays where the user scrolled
    /// it.
    fn follow(&self, tabs: &[PanelTab], active: Option<&PanelTab>) {
        if self.shown.borrow().as_ref() == active {
            return;
        }
        self.shown.replace(active.cloned());
        if let Some(index) = tabs.iter().position(|tab| Some(tab) == active) {
            self.handle.scroll_to_item(index);
        }
    }

    /// Goes over the strip, after it, and scrolls to the tab at `active`
    /// again when the strip's width or the tab's place or width changed, such
    /// as by taking a file's name. `view` draws the strip.
    fn watch(&self, active: Option<usize>, view: EntityId) -> impl IntoElement + use<> {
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
                    // A view takes no change while it is drawn.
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
/// buttons. With `in_title_bar` the title bar holds them instead, over the
/// panel, as upstream's right panel tab bar sits in the top bar's row. The
/// panel is in [`CONTEXT`].
pub fn with_header<H: Host>(
    host: &H,
    content: AnyElement,
    in_title_bar: bool,
    cx: &mut Context<H>,
) -> AnyElement {
    v_flex()
        .key_context(CONTEXT)
        .track_focus(host.panel_focus())
        .size_full()
        .when(!in_title_bar, |this| {
            this.child(
                h_flex()
                    .flex_none()
                    .h(px(look::TAB_STRIP_HEIGHT))
                    .px_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(strip(host, cx))
                    .child(host.layout_buttons(cx)),
            )
        })
        .child(div().flex_1().min_h_0().overflow_hidden().child(content))
        .into_any_element()
}

/// The panel's tabs, then upstream's "+" with the tools the panel can add,
/// for the header row or the top bar over the panel.
pub fn strip<H: Host>(host: &H, cx: &mut Context<H>) -> AnyElement {
    let tabs = host.panel_tabs();
    let scroll = host.tab_scroll();
    let active = tabs.active().cloned();
    scroll.follow(tabs.tabs(), active.as_ref());
    let rendered: Vec<AnyElement> = tabs
        .tabs()
        .iter()
        .enumerate()
        .map(|(index, tab)| render_tab(host, index, tab, Some(tab) == active.as_ref(), cx))
        .collect();
    let shown = tabs
        .tabs()
        .iter()
        .position(|tab| Some(tab) == active.as_ref());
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
                .children(add_tool(host, cx)),
        )
        .child(scroll.watch(shown, cx.entity_id()))
        .into_any_element()
}

/// Upstream's "+" after the panel's tabs: the launcher as a menu, shown
/// while anything in it can open.
fn add_tool<H: Host>(host: &H, cx: &mut Context<H>) -> Option<AnyElement> {
    let offers = host.launcher_offers(cx);
    if !launcher::any_available(&offers) {
        return None;
    }
    host.add_menu()
        .update(cx, |menu, _| menu.set_offers(offers));
    let (menu, host_entity) = (host.add_menu().clone(), cx.weak_entity());
    Some(
        Popover::new("add-panel-surface")
            .anchor(Anchor::TopLeft)
            .p_1()
            .open(host.add_menu_open())
            .track_focus(&host.add_menu().focus_handle(cx))
            .on_open_change(move |open, _, cx| {
                // The view outlives its menus.
                let _ = host_entity.update(cx, |this, cx| {
                    this.set_add_menu_open(*open);
                    if *open {
                        this.add_menu().update(cx, |menu, _| menu.reset());
                    }
                    cx.notify();
                });
            })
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

fn render_tab<H: Host>(
    host: &H,
    index: usize,
    tab: &PanelTab,
    active: bool,
    cx: &mut Context<H>,
) -> AnyElement {
    let Face {
        label,
        pending,
        path,
        status,
        logo,
    } = host.tab_face(tab, cx);
    let named = status.map(|status| (label.clone(), status));
    let icon = logo.unwrap_or_else(|| icon(tab, path.is_some()).size_3().into_any_element());
    let (closing, shown) = (tab.clone(), tab.clone());
    let close = Button::new(("close-panel-tab", index))
        .ghost()
        .icon(Icon::new(IconName::Close).size_3())
        .tooltip(t(cx).close)
        .on_click(cx.listener(move |this: &mut H, _, _, cx| {
            cx.stop_propagation();
            this.close_tab(&closing, cx);
        }));
    look::pill_tab_with(
        ("panel-tab", index),
        icon,
        label,
        active,
        pending,
        close,
        cx,
    )
    .when_some(path, |this, path| {
        this.tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
    })
    .when_some(named, |this, (label, status)| {
        this.tooltip(move |window, cx| {
            let (label, status) = (label.clone(), status.clone());
            Tooltip::element(move |_, cx| {
                v_flex().child(label.clone()).child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(status.clone()),
                )
            })
            .build(window, cx)
        })
    })
    .on_click(cx.listener(move |this: &mut H, _, _, cx| {
        this.activate_tab(&shown, cx);
    }))
    .into_any_element()
}

/// The tab's icon, by its kind. A Files tab that shows a file takes the
/// file's, as upstream's file tab.
fn icon(tab: &PanelTab, shows_file: bool) -> Icon {
    match tab {
        PanelTab::File(_) => IconName::File.into(),
        PanelTab::MacApp => Icon::new(Lucide::AppWindowMac),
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
        PanelTab::Tool(ToolTab::Device) => gpui_kit::assets::IconName::Smartphone.into(),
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
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.scroll.follow(&self.tabs, self.tabs.get(self.active));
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
                .child(self.scroll.watch(Some(self.active), cx.entity_id()))
        }
    }

    #[gpui_kit::test]
    fn the_strip_scrolls_to_a_tab_only_as_it_comes_to_show(cx: &mut TestAppContext) {
        let (strip, cx) = cx.add_window_view(|_, _| Strip {
            tabs: (0..2).map(PanelTab::Preview).collect(),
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
            strip.tabs.extend((2..4).map(PanelTab::Preview));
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
