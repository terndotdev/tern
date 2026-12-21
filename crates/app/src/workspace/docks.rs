//! The tool panel and terminal drawer share the space beside the sidebar.

use crate::prefs::panels::{Dock, PanelLayouts, PanelMode, Surface};

use super::*;

/// Below this width, the conversation and a side dock cannot both show
/// their controls comfortably. Use the bottom until there is room again.
const SIDE_BY_SIDE_WIDTH: f32 = 640.;
const MAIN_WIDTH: f32 = 360.;
const MAIN_HEIGHT: f32 = 200.;
// Leave room for the list beside its detail pane.
const LISTING_WIDTH: f32 = 540.;

#[derive(Clone, Copy)]
struct Area {
    width: f32,
    height: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    fn take(
        &mut self,
        surface: Surface,
        dock: Dock,
        requested: f32,
        sibling: f32,
        listing: bool,
    ) -> Split {
        let (total, edge, main) = match dock {
            Dock::Right => (
                self.width,
                self.right,
                if listing { LISTING_WIDTH } else { MAIN_WIDTH },
            ),
            Dock::Bottom => (self.height, self.bottom, MAIN_HEIGHT),
        };
        // On a small window, proportionally share the space left. In
        // particular, neither bottom pane can squeeze the other to zero.
        let share = if listing || sibling > 0. { 3. } else { 2. };
        let max = (total - main - sibling)
            .max(total / share)
            .min(f32::from(Surface::max_extent(dock)));
        let min = f32::from(surface.min_extent(dock)).min(max);
        let extent = requested.clamp(min, max);
        let (right, width) = match dock {
            Dock::Right => (edge, extent),
            Dock::Bottom => (self.right, self.width),
        };
        match dock {
            Dock::Right => {
                self.width -= extent;
                self.right -= extent;
            }
            Dock::Bottom => {
                self.height -= extent;
                self.bottom -= extent;
            }
        }
        Split {
            surface,
            dock,
            extent,
            edge,
            min,
            max,
            right,
            width,
        }
    }
}

#[derive(Clone, Copy)]
struct Split {
    surface: Surface,
    dock: Dock,
    extent: f32,
    edge: f32,
    min: f32,
    max: f32,
    right: f32,
    width: f32,
}

#[derive(Clone, Copy)]
pub(super) struct DockResize(Split);

#[derive(Clone, Copy)]
pub(super) struct DraggedExtent {
    surface: Surface,
    dock: Dock,
    extent: f32,
}

impl DockResize {
    fn at(self, position: Point<Pixels>) -> DraggedExtent {
        let split = self.0;
        let position = match split.dock {
            Dock::Right => position.x,
            Dock::Bottom => position.y,
        };
        DraggedExtent {
            surface: split.surface,
            dock: split.dock,
            extent: (split.edge - f32::from(position)).clamp(split.min, split.max),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    outer: Option<Split>,
    inner: Option<Split>,
    pub(super) fill: Option<Surface>,
    rest: Area,
    compact: bool,
}

impl Layout {
    fn new(
        viewport: gpui_kit::Size<Pixels>,
        sidebar: f32,
        prefs: PanelLayouts,
        tools: bool,
        terminal: bool,
        listing: bool,
        drag: Option<DraggedExtent>,
    ) -> Self {
        let right = f32::from(viewport.width);
        let bottom = f32::from(viewport.height);
        let mut rest = Area {
            width: (right - sidebar).max(0.),
            height: (bottom - look::TOP_BAR_HEIGHT).max(0.),
            right,
            bottom,
        };
        let compact = rest.width < SIDE_BY_SIDE_WIDTH;
        let dock_for = |surface| {
            if listing && surface == Surface::Tools {
                Dock::Right
            } else if compact {
                Dock::Bottom
            } else {
                prefs.get(surface).dock
            }
        };
        let shown = |surface| match surface {
            Surface::Tools => tools,
            Surface::Terminal => terminal,
        };
        let fill = [Surface::Tools, Surface::Terminal]
            .into_iter()
            .find(|&surface| {
                shown(surface) && !listing && prefs.get(surface).mode == PanelMode::Maximized
            });
        // Ordinarily the tools are the outer dock. While they fill the
        // workspace the drawer can still take a split against its own edge.
        let first = if fill == Some(Surface::Tools) {
            Surface::Terminal
        } else {
            Surface::Tools
        };
        let mut splits = [first, first.other()]
            .into_iter()
            .filter(|&surface| shown(surface) && fill != Some(surface))
            .peekable();
        let mut take = |surface, sibling: Option<Surface>| {
            let saved = prefs.get(surface);
            let dock = dock_for(surface);
            let sibling = sibling
                .filter(|&sibling| dock_for(sibling) == dock)
                .map_or(0., |sibling| f32::from(sibling.min_extent(dock)));
            let extent = drag
                .filter(|drag| drag.surface == surface && drag.dock == dock)
                .map_or_else(|| saved.extent(dock), |drag| drag.extent);
            rest.take(surface, dock, extent, sibling, listing)
        };
        let outer = splits
            .next()
            .map(|surface| take(surface, splits.peek().copied()));
        let inner = splits.next().map(|surface| take(surface, None));
        Self {
            outer,
            inner,
            fill,
            rest,
            compact,
        }
    }

    fn split(&self, surface: Surface) -> Option<Split> {
        [self.outer, self.inner]
            .into_iter()
            .flatten()
            .find(|split| split.surface == surface)
    }

    pub(super) fn title_tabs_width(&self) -> Option<Pixels> {
        self.split(Surface::Tools)
            .filter(|split| split.dock == Dock::Right && split.extent >= 360.)
            .map(|split| px(split.extent))
    }

    pub(super) fn tools_right_and_width(&self) -> (Pixels, Pixels) {
        let (right, width) = self
            .split(Surface::Tools)
            .map_or((self.rest.right, self.rest.width), |split| {
                (split.right, split.width)
            });
        (px(right), px(width))
    }
}

impl Workspace {
    pub(super) fn render_dock_buttons(&self, surface: Surface, cx: &mut Context<Self>) -> Div {
        let t = t(cx);
        let panel = prefs::get(cx).panels.get(surface);
        let destination = panel.dock.other();
        let (position_icon, position_label) = match destination {
            Dock::Right => (
                Lucide::PanelRight,
                if self.docks.as_ref().is_some_and(|layout| layout.compact) {
                    t.dock_right_when_wide
                } else {
                    t.dock_right
                },
            ),
            Dock::Bottom => (Lucide::PanelBottom, t.dock_bottom),
        };
        let maximized = panel.mode == PanelMode::Maximized;
        let (position_id, size_id, size_label) = match surface {
            Surface::Tools => (
                "dock-tool-panel",
                "size-tool-panel",
                if maximized {
                    t.restore_tools
                } else {
                    t.maximize_tools
                },
            ),
            Surface::Terminal => (
                "dock-terminal-drawer",
                "size-terminal-drawer",
                if maximized {
                    t.restore_drawer
                } else {
                    t.maximize_drawer
                },
            ),
        };
        h_flex()
            .flex_none()
            .gap_1()
            .child(
                look::icon_button(position_id, position_icon, position_label).on_click(
                    cx.listener(move |this, _, _, cx| {
                        prefs::update_panels(|panels| panels.move_to(surface, destination), cx);
                        this.dragged_dock = None;
                        cx.notify();
                    }),
                ),
            )
            .child(
                look::icon_button(
                    size_id,
                    if maximized {
                        Lucide::Minimize
                    } else {
                        Lucide::Maximize
                    },
                    size_label,
                )
                .selected(maximized)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mode = if maximized {
                        PanelMode::Expanded
                    } else {
                        PanelMode::Maximized
                    };
                    prefs::update_panels(|panels| panels.set_mode(surface, mode), cx);
                    this.dragged_dock = None;
                    cx.notify();
                })),
            )
    }

    pub(super) fn dock_hides_conversation(&self, cx: &App) -> bool {
        let panels = prefs::get(cx).panels;
        let tools_fill = self.panel.tabs.is_shown() && panels.tools.mode == PanelMode::Maximized;
        let drawer_fill = self.drawer_is_open() && panels.terminal.mode == PanelMode::Maximized;
        tools_fill || drawer_fill
    }

    pub(super) fn focus_after_collapse(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(listing) = &self.listing {
            listing.focus(window, cx);
        } else if self.dock_hides_conversation(cx) {
            window.focus(&self.focus_handle, cx);
        } else {
            self.thread_view
                .update(cx, |view, cx| view.focus_composer(window, cx));
        }
    }

    pub(super) fn arrange_docks(
        &mut self,
        tools: bool,
        terminal: bool,
        window: &Window,
        cx: &App,
    ) -> Layout {
        if !cx.has_active_drag() {
            self.dragged_dock = None;
        }
        let sidebar = if self.sidebar_hidden {
            0.
        } else {
            self.sidebar_width(window, cx)
        };
        let layout = Layout::new(
            window.viewport_size(),
            sidebar,
            prefs::get(cx).panels,
            tools,
            terminal,
            self.listing.is_some(),
            self.dragged_dock,
        );
        self.docks = Some(layout);
        layout
    }

    pub(super) fn compose_docks(
        &self,
        layout: Layout,
        conversation: Option<AnyElement>,
        tools: Option<AnyElement>,
        terminal: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut tools = tools;
        let mut terminal = terminal;
        let mut take = |surface| match surface {
            Surface::Tools => tools.take(),
            Surface::Terminal => terminal.take(),
        };
        let mut main = layout
            .fill
            .and_then(&mut take)
            .or(conversation)
            .unwrap_or_else(|| Empty.into_any_element());
        for split in [layout.inner, layout.outer].into_iter().flatten() {
            let pane = take(split.surface);
            let theme = cx.theme();
            let side = split.dock == Dock::Right;
            let dock = v_flex()
                .relative()
                .flex_none()
                .bg(theme.background)
                .border_color(theme.border)
                .map(|this| {
                    if side {
                        this.w(px(split.extent)).h_full().border_l_1()
                    } else {
                        this.h(px(split.extent)).w_full().border_t_1()
                    }
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .children(pane),
                )
                .child(self.dock_edge(split, cx));
            let remainder = div().flex_1().min_w_0().min_h_0().size_full().child(main);
            let row = if side { h_flex() } else { v_flex() };
            main = row
                .size_full()
                .child(remainder)
                .child(dock)
                .into_any_element();
        }
        main
    }

    fn dock_edge(&self, split: Split, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = match split.surface {
            Surface::Tools => "tool-panel-edge",
            Surface::Terminal => "terminal-drawer-edge",
        };
        let dragging = self
            .dragged_dock
            .is_some_and(|drag| drag.surface == split.surface);
        let edge = match split.dock {
            Dock::Right => super::right_panel::resize_edge(id, dragging, cx).left(px(-3.)),
            Dock::Bottom => super::right_panel::resize_row_edge(id, dragging, cx),
        };
        edge.on_drag(DockResize(split), |_, _, _, cx| {
            cx.new(|_| super::right_panel::NoDragImage)
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if event.click_count() == 2 {
                this.dragged_dock = None;
                prefs::update_panels(
                    |panels| {
                        panels.resize(
                            split.surface,
                            split.dock,
                            f32::from(split.surface.default_extent(split.dock)),
                        );
                    },
                    cx,
                );
                cx.notify();
            }
        }))
    }

    pub(super) fn drag_dock_edge(
        &mut self,
        event: &DragMoveEvent<DockResize>,
        cx: &mut Context<Self>,
    ) {
        self.dragged_dock = Some(event.drag(cx).at(event.event.position));
        cx.notify();
    }

    pub(super) fn end_dock_drag(
        &mut self,
        drag: DockResize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.dragged_dock = None;
        let end = drag.at(window.mouse_position());
        prefs::update_panels(
            |panels| panels.resize(end.surface, end.dock, end.extent),
            cx,
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};
    use tern_ui::look;

    use super::{Dock, DockResize, Layout, PanelLayouts, PanelMode, Surface};

    fn split_layout(width: f32, height: f32, prefs: PanelLayouts) -> Layout {
        Layout::new(
            size(px(width), px(height)),
            280.,
            prefs,
            true,
            true,
            false,
            None,
        )
    }

    #[test]
    fn defaults_keep_the_terminal_below_the_conversation_beside_tools() {
        let layout = split_layout(1200., 800., PanelLayouts::default());
        let tools = layout.outer.unwrap();
        let terminal = layout.inner.unwrap();
        assert_eq!(
            (tools.surface, tools.dock, tools.extent),
            (Surface::Tools, Dock::Right, 520.)
        );
        assert_eq!(
            (terminal.surface, terminal.dock, terminal.extent),
            (Surface::Terminal, Dock::Bottom, 300.)
        );
        assert_eq!(terminal.width, 400.);
        assert_eq!(layout.title_tabs_width(), Some(px(520.)));
    }

    #[test]
    fn narrow_and_short_windows_keep_both_headers_and_restore_the_wide_layout() {
        let prefs = PanelLayouts::default();
        let narrow = split_layout(800., 430., prefs);
        let tools = narrow.outer.unwrap();
        let terminal = narrow.inner.unwrap();
        assert_eq!(tools.dock, Dock::Bottom);
        assert_eq!(terminal.dock, Dock::Bottom);
        assert!(tools.extent > look::TAB_STRIP_HEIGHT);
        assert!(terminal.extent > look::TAB_STRIP_HEIGHT);
        assert!(narrow.rest.height >= 120.);
        assert_eq!(narrow.title_tabs_width(), None);
        assert_eq!(
            split_layout(1200., 800., prefs).title_tabs_width(),
            Some(px(520.))
        );
    }

    #[test]
    fn switching_maximized_surface_preserves_both_sizes_and_the_other_split() {
        let mut panels = PanelLayouts::default();
        panels.move_to(Surface::Terminal, Dock::Right);
        panels.set_mode(Surface::Tools, PanelMode::Maximized);
        let layout = split_layout(1600., 800., panels);
        assert_eq!(layout.fill, Some(Surface::Tools));
        assert_eq!(layout.outer.unwrap().surface, Surface::Terminal);
        assert_eq!(layout.tools_right_and_width(), (px(1180.), px(900.)));
        assert!(layout.inner.is_none());

        panels.set_mode(Surface::Terminal, PanelMode::Maximized);
        let layout = split_layout(1600., 800., panels);
        assert_eq!(layout.fill, Some(Surface::Terminal));
        assert_eq!(layout.title_tabs_width(), Some(px(520.)));

        panels.set_mode(Surface::Terminal, PanelMode::Expanded);
        let layout = split_layout(1600., 800., panels);
        assert_eq!(layout.fill, None);
        assert_eq!(layout.split(Surface::Terminal).unwrap().extent, 420.);
    }

    #[test]
    fn listing_keeps_the_page_beside_tools_even_when_the_thread_panel_is_maximized() {
        let mut panels = PanelLayouts::default();
        panels.move_to(Surface::Tools, Dock::Bottom);
        panels.set_mode(Surface::Tools, PanelMode::Maximized);
        let layout = Layout::new(
            size(px(1600.), px(800.)),
            280.,
            panels,
            true,
            false,
            true,
            None,
        );
        assert_eq!(layout.fill, None);
        let tools = layout.split(Surface::Tools).unwrap();
        assert_eq!((tools.dock, tools.extent), (Dock::Right, 520.));

        let narrower = Layout::new(
            size(px(1200.), px(800.)),
            280.,
            panels,
            true,
            false,
            true,
            None,
        );
        assert_eq!(narrower.rest.width, super::LISTING_WIDTH);
    }

    #[test]
    fn inner_split_drag_measures_back_from_the_outer_split() {
        let mut panels = PanelLayouts::default();
        panels.move_to(Surface::Tools, Dock::Bottom);
        let layout = split_layout(1200., 1250., panels);
        let drawer = layout.split(Surface::Terminal).unwrap();
        let end = DockResize(drawer).at(point(px(800.), px(600.)));
        assert_eq!(end.surface, Surface::Terminal);
        assert_eq!(end.dock, Dock::Bottom);
        assert_eq!(end.extent, 290.);
        assert_eq!(
            DockResize(drawer).at(point(px(800.), px(20.))).extent,
            drawer.max
        );
    }
}
