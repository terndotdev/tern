//! The tool panel and the terminal drawer docked beside or below the
//! conversation, upstream's right panel and thread terminal drawer: the
//! panes with their edges to drag, and the buttons in each one's header that
//! move it to the other edge and maximize it.
//!
//! The app gives what each pane shows, holds what the docks keep while tern runs
//! ([`Docks`]), and changes the layout its settings keep between launches as a
//! [`LayoutChange`] says. How the space is shared is [`Layout`].

use crate::placement::sizes::SizedBy;
use crate::placement::{Dock, PanelLayouts, PanelMode, Surface};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::Sends;
use tern_ui::look::{self, Lucide};
use tern_ui::resize::{DragUntilRelease as _, column_edge, row_edge};

use crate::text::t;
use crate::window_controls;

mod layout;

pub use layout::{DockResize, LISTING_WIDTH, Layout, MAIN_WIDTH};
use layout::{DraggedExtent, Frame, Split};

/// How the user has a surface show from now on, which the app keeps for the next launch.
pub enum LayoutChange {
    /// Docks it at that edge.
    MoveTo(Surface, Dock),
    Size(Surface, PanelMode),
    /// Makes it that wide at the right edge, or that tall at the bottom.
    Resize(Surface, Dock, f32),
}

impl LayoutChange {
    pub fn apply(self, panels: &mut PanelLayouts) {
        match self {
            Self::MoveTo(surface, dock) => panels.move_to(surface, dock),
            Self::Size(surface, mode) => panels.set_mode(surface, mode),
            Self::Resize(surface, dock, extent) => panels.resize(surface, dock, extent),
        }
    }
}

/// The docks as they were last laid out, and the edge dragged now.
#[derive(Default)]
pub struct Docks {
    layout: Option<Layout>,
    dragged: Option<DraggedExtent>,
    /// What the panel's size went by when it was last laid out.
    sized_by: SizedBy,
}

/// What there is to lay out beside the sidebar.
pub struct Shown {
    pub tools: bool,
    pub terminal: bool,
    /// The least that a page keeps which shows in place of the conversation,
    /// such as the pull requests: [`LISTING_WIDTH`] or [`MAIN_WIDTH`].
    pub page: Option<f32>,
    /// What the panel's size goes by now.
    pub sized_by: SizedBy,
}

impl Docks {
    /// Lays out what shows beside a sidebar `sidebar` wide, as `panels` says
    /// and as the edge dragged now has it.
    pub fn arrange(
        &mut self,
        shown: Shown,
        sidebar: f32,
        panels: PanelLayouts,
        window: &Window,
        cx: &App,
    ) -> Layout {
        // An edge dragged beside another thread or page, or with another kind
        // of tab showing, has no say here.
        let moved = !self.sized_by.is_same(&shown.sized_by)
            && (self.dragged).is_some_and(|drag| drag.surface == Surface::Tools);
        if moved || !cx.has_active_drag() {
            self.dragged = None;
        }
        self.sized_by = shown.sized_by;
        let layout = Layout::new(
            Frame {
                size: window.viewport_size(),
                controls: window_controls::width_at_right(window, cx),
            },
            sidebar,
            panels,
            shown.tools,
            shown.terminal,
            shown.page,
            self.dragged,
        );
        self.layout = Some(layout);
        layout
    }

    /// How wide the conversation was last laid out, `None` where a surface
    /// takes its place.
    pub fn conversation_width(&self) -> Option<f32> {
        self.layout.as_ref().and_then(Layout::conversation_width)
    }

    /// Follows the edge that `drag` holds to `position`, and whether that is still the edge
    /// of what the panel's size goes by now, `sized_by`.
    pub fn drag(&mut self, drag: &DockResize, position: Point<Pixels>, sized_by: &SizedBy) -> bool {
        let follows = drag.is_for(sized_by);
        if follows {
            self.dragged = Some(self.follow(drag, position));
        }
        follows
    }

    /// Lets go of the edge that is dragged, if one is: the layout changes another way.
    pub fn let_go(&mut self) {
        self.dragged = None;
    }

    /// The size that `drag` left as it was let go at `position`, which
    /// [`tern_ui::resize::on_release`] tells. One that began beside another thread or
    /// page, or with another kind of tab showing, leaves every size as it was.
    pub fn release(
        &mut self,
        drag: &DockResize,
        position: Point<Pixels>,
        sized_by: &SizedBy,
    ) -> Option<LayoutChange> {
        self.let_go();
        drag.is_for(sized_by).then(|| {
            let end = self.follow(drag, position);
            LayoutChange::Resize(end.surface, end.dock, end.extent)
        })
    }

    /// Where the edge that `drag` holds is with the pointer at `position`, as
    /// the docks are laid out now: the edge of a dock beside another moves with
    /// that one's size, which a tab or a thread that comes to show can change.
    fn follow(&self, drag: &DockResize, position: Point<Pixels>) -> DraggedExtent {
        let now = self.layout.and_then(|layout| {
            layout
                .split(drag.split.surface)
                .filter(|split| split.dock == drag.split.dock)
        });
        now.unwrap_or(drag.split).dragged_to(position)
    }

    /// The tool panel's right edge in the window and its width, as it was
    /// last laid out.
    pub fn tools_right_and_width(&self) -> Option<(Pixels, Pixels)> {
        self.layout.as_ref().map(Layout::tools_right_and_width)
    }
}

/// The buttons in the header of `surface` that dock it at the other edge,
/// and maximize or restore it. It shows as `panels` have it.
pub fn layout_buttons(
    docks: &Docks,
    panels: PanelLayouts,
    surface: Surface,
    change: Sends<LayoutChange>,
    cx: &App,
) -> Div {
    let t = t(cx);
    let panel = panels.get(surface);
    let destination = panel.dock.other();
    let (position_icon, position_label) = match destination {
        Dock::Right => (
            Lucide::PanelRight,
            if docks.layout.is_some_and(|layout| layout.compact) {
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
    let resize = change.clone();
    h_flex()
        .flex_none()
        .gap_1()
        .child(
            look::icon_button(position_id, position_icon, position_label).on_click(
                move |_, _, cx| change.send(LayoutChange::MoveTo(surface, destination), cx),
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
            .on_click(move |_, _, cx| {
                let mode = if maximized {
                    PanelMode::Expanded
                } else {
                    PanelMode::Maximized
                };
                resize.send(LayoutChange::Size(surface, mode), cx);
            }),
        )
}

/// The `tools` and the `terminal` docked as `layout` says beside the
/// `conversation`, or in its place.
pub fn compose(
    docks: &Docks,
    layout: Layout,
    conversation: Option<AnyElement>,
    tools: Option<AnyElement>,
    terminal: Option<AnyElement>,
    change: &Sends<LayoutChange>,
    cx: &App,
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
            .child(edge(docks, split, change.clone(), cx));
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

/// The edge of a dock, dragged to resize it. A double-click on it goes back
/// to the default size.
fn edge(docks: &Docks, split: Split, change: Sends<LayoutChange>, cx: &App) -> Stateful<Div> {
    let id = match split.surface {
        Surface::Tools => "tool-panel-edge",
        Surface::Terminal => "terminal-drawer-edge",
    };
    let dragging = docks
        .dragged
        .is_some_and(|drag| drag.surface == split.surface);
    let edge = match split.dock {
        Dock::Right => column_edge(id, dragging, cx).left(px(-3.)),
        Dock::Bottom => row_edge(id, dragging, cx),
    };
    let drag = DockResize {
        split,
        sized_by: docks.sized_by.clone(),
    };
    edge.drag_until_release(drag).on_click(move |event, _, cx| {
        if event.click_count() == 2 {
            let extent = f32::from(split.surface.default_extent(split.dock));
            change.send(LayoutChange::Resize(split.surface, split.dock, extent), cx);
        }
    })
}
