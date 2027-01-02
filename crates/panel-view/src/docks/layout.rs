//! How the tool panel and the terminal drawer share the space beside the
//! sidebar: which docks where, how wide or high it is, and which fills the
//! whole of it.

use crate::placement::sizes::SizedBy;
use crate::placement::{Dock, PanelLayouts, PanelMode, Surface};
use gpui_kit::{Pixels, Point, Size, px};
use tern_ui::look;

/// Below this width, the conversation and a side dock cannot both show
/// their controls comfortably. Use the bottom until there is room again.
const SIDE_BY_SIDE_WIDTH: f32 = 640.;
/// The least a page with a side dock keeps, as the conversation does.
pub const MAIN_WIDTH: f32 = 360.;
const MAIN_HEIGHT: f32 = 200.;
/// The least that leaves room for a list beside its detail pane.
pub const LISTING_WIDTH: f32 = 540.;
/// The least of the top bar that holds the panel's tabs with the buttons after
/// them, besides what the window's own buttons take. The panel has it at its
/// narrowest.
const TITLE_TABS_WIDTH: f32 = 360.;

/// The window that the docks are laid out in.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub(super) size: Size<Pixels>,
    /// How wide the window's own buttons are at the right end of its top bar.
    pub(super) controls: Pixels,
}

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
        page: Option<f32>,
    ) -> Split {
        let (total, edge, main) = match dock {
            Dock::Right => (self.width, self.right, page.unwrap_or(MAIN_WIDTH)),
            Dock::Bottom => (self.height, self.bottom, MAIN_HEIGHT),
        };
        // On a small window, proportionally share the space left. In
        // particular, neither bottom pane can squeeze the other to zero.
        let share = if page.is_some() || sibling > 0. {
            3.
        } else {
            2.
        };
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

/// A docked surface and the space it takes from what lies beside it.
#[derive(Clone, Copy)]
pub(super) struct Split {
    pub(super) surface: Surface,
    pub(super) dock: Dock,
    pub(super) extent: f32,
    edge: f32,
    min: f32,
    max: f32,
    right: f32,
    width: f32,
}

impl Split {
    /// The extent the dock has with its edge dragged to `position`.
    pub(super) fn dragged_to(self, position: Point<Pixels>) -> DraggedExtent {
        let position = match self.dock {
            Dock::Right => position.x,
            Dock::Bottom => position.y,
        };
        DraggedExtent {
            surface: self.surface,
            dock: self.dock,
            extent: (self.edge - f32::from(position)).clamp(self.min, self.max),
        }
    }
}

/// What a drag on a dock's edge carries.
#[derive(Clone)]
pub struct DockResize {
    pub(super) split: Split,
    /// What the tool panel's size went by as the drag began.
    pub(super) sized_by: SizedBy,
}

/// How wide or high a dock is while its edge is dragged.
#[derive(Clone, Copy)]
pub(super) struct DraggedExtent {
    pub(super) surface: Surface,
    pub(super) dock: Dock,
    pub(super) extent: f32,
}

impl DockResize {
    /// Whether the drag still resizes what shows, now that the panel's size
    /// goes by `by`. The drawer has one size, while the panel's is only for
    /// where the drag began.
    pub(super) fn is_for(&self, by: &SizedBy) -> bool {
        self.split.surface == Surface::Terminal || self.sized_by.is_same(by)
    }
}

/// Where the tool panel and the terminal drawer show.
#[derive(Clone, Copy)]
pub struct Layout {
    pub(super) outer: Option<Split>,
    pub(super) inner: Option<Split>,
    /// The surface that takes the conversation's place.
    pub fill: Option<Surface>,
    rest: Area,
    /// How wide the window's own buttons are in the bar's part over the panel.
    controls: Pixels,
    /// Whether the window is too narrow to dock beside the conversation.
    pub(super) compact: bool,
}

impl Layout {
    /// Lays out the surfaces that show in the window `frame`, beside a
    /// sidebar `sidebar` wide. A `page` such as the pull requests, which
    /// shows in place of the conversation, keeps that much of the width.
    pub(super) fn new(
        frame: Frame,
        sidebar: f32,
        prefs: PanelLayouts,
        tools: bool,
        terminal: bool,
        page: Option<f32>,
        drag: Option<DraggedExtent>,
    ) -> Self {
        let right = f32::from(frame.size.width);
        let bottom = f32::from(frame.size.height);
        let mut rest = Area {
            width: (right - sidebar).max(0.),
            height: (bottom - look::TOP_BAR_HEIGHT).max(0.),
            right,
            bottom,
        };
        let compact = rest.width < SIDE_BY_SIDE_WIDTH;
        let dock_for = |surface| {
            if page.is_some() && surface == Surface::Tools {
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
                shown(surface) && page.is_none() && prefs.get(surface).mode == PanelMode::Maximized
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
            rest.take(surface, dock, extent, sibling, page)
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
            controls: frame.controls,
            compact,
        }
    }

    pub(super) fn split(&self, surface: Surface) -> Option<Split> {
        [self.outer, self.inner]
            .into_iter()
            .flatten()
            .find(|split| split.surface == surface)
    }

    /// How wide the conversation is, unless a surface takes its place.
    pub(super) fn conversation_width(&self) -> Option<f32> {
        self.fill.is_none().then_some(self.rest.width)
    }

    /// How wide the title bar's part over the panel is, when it holds the
    /// panel's tabs: the panel is at the right, and wide enough for them
    /// beside the window's own buttons. Otherwise the panel's header has them.
    pub fn title_tabs_width(&self) -> Option<Pixels> {
        let least = TITLE_TABS_WIDTH + f32::from(self.controls);
        self.split(Surface::Tools)
            .filter(|split| split.dock == Dock::Right && split.extent >= least)
            .map(|split| px(split.extent))
    }

    /// The tool panel's right edge in the window and its width.
    pub(super) fn tools_right_and_width(&self) -> (Pixels, Pixels) {
        let (right, width) = self
            .split(Surface::Tools)
            .map_or((self.rest.right, self.rest.width), |split| {
                (split.right, split.width)
            });
        (px(right), px(width))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};
    use tern_ui::look;

    use super::{Dock, Frame, Layout, PanelLayouts, PanelMode, Surface};

    /// A window with nothing of its own at the right of its top bar, as on
    /// macOS.
    fn frame(width: f32, height: f32) -> Frame {
        Frame {
            size: size(px(width), px(height)),
            controls: px(0.),
        }
    }

    fn split_layout(width: f32, height: f32, prefs: PanelLayouts) -> Layout {
        Layout::new(frame(width, height), 280., prefs, true, true, None, None)
    }

    #[test]
    fn defaults_keep_the_terminal_below_the_conversation_beside_tools() {
        let layout = split_layout(1200., 800., PanelLayouts::default());
        let tools = layout.outer.unwrap();
        let terminal = layout.inner.unwrap();
        assert_eq!(
            (tools.surface, tools.dock, tools.extent),
            (Surface::Tools, Dock::Right, 360.)
        );
        assert_eq!(
            (terminal.surface, terminal.dock, terminal.extent),
            (Surface::Terminal, Dock::Bottom, 300.)
        );
        assert_eq!(terminal.width, 560.);
        assert_eq!(layout.title_tabs_width(), Some(px(360.)));
    }

    /// The window's buttons took their room from the tabs on Windows and Linux.
    /// At the panel's narrowest the tab was cut short and the "+" was gone.
    #[test]
    fn the_title_bar_holds_the_tabs_once_they_have_room_beside_the_windows_buttons() {
        let tabs_width = |controls: f32, panel: f32| {
            let mut prefs = PanelLayouts::default();
            prefs.resize(Surface::Tools, Dock::Right, panel);
            let frame = Frame {
                controls: px(controls),
                ..frame(1600., 800.)
            };
            let layout = Layout::new(frame, 280., prefs, true, false, None, None);
            // The panel is as wide as ever, whichever row has its tabs.
            assert_eq!(layout.split(Surface::Tools).unwrap().extent, panel);
            layout.title_tabs_width()
        };
        // macOS, then Linux with the close button alone, then Windows and
        // Linux with all three.
        for (controls, least) in [(0., 360.), (34., 394.), (102., 462.)] {
            assert_eq!(tabs_width(controls, least), Some(px(least)));
            if controls > 0. {
                assert_eq!(tabs_width(controls, 360.), None);
                assert_eq!(tabs_width(controls, least - 1.), None);
            }
        }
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
            Some(px(360.))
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
        assert_eq!(layout.title_tabs_width(), Some(px(360.)));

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
            frame(1600., 800.),
            280.,
            panels,
            true,
            false,
            Some(super::LISTING_WIDTH),
            None,
        );
        assert_eq!(layout.fill, None);
        let tools = layout.split(Surface::Tools).unwrap();
        assert_eq!((tools.dock, tools.extent), (Dock::Right, 360.));

        // A wider panel gives way to the list in a narrower window.
        panels.resize(Surface::Tools, Dock::Right, 520.);
        let narrower = Layout::new(
            frame(1200., 800.),
            280.,
            panels,
            true,
            false,
            Some(super::LISTING_WIDTH),
            None,
        );
        assert_eq!(narrower.rest.width, super::LISTING_WIDTH);
        // A page of one pane gives way to a panel at its narrowest.
        let small = frame(1000., 800.);
        let page = Some(super::MAIN_WIDTH);
        let layout = Layout::new(small, 280., panels, true, false, page, None);
        assert_eq!(layout.split(Surface::Tools).unwrap().extent, 360.);
    }

    #[test]
    fn inner_split_drag_measures_back_from_the_outer_split() {
        let mut panels = PanelLayouts::default();
        panels.move_to(Surface::Tools, Dock::Bottom);
        let layout = split_layout(1200., 1250., panels);
        let drawer = layout.split(Surface::Terminal).unwrap();
        let end = drawer.dragged_to(point(px(800.), px(600.)));
        assert_eq!(end.surface, Surface::Terminal);
        assert_eq!(end.dock, Dock::Bottom);
        assert_eq!(end.extent, 290.);
        assert_eq!(
            drawer.dragged_to(point(px(800.), px(20.))).extent,
            drawer.max
        );
    }
}
