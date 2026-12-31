//! The tool panel and the terminal drawer docked beside or below the
//! conversation, upstream's right panel and thread terminal drawer: the
//! panes with their edges to drag, and the buttons in each one's header that
//! move it to the other edge and maximize it.
//!
//! The workspace gives what each pane shows, and reaches the docks through
//! [`Host`]: what they keep while tern runs ([`Docks`]), and the layout its
//! settings keep between launches. How the space is shared is [`Layout`].

use crate::placement::sizes::SizedBy;
use crate::placement::{Dock, PanelLayouts, PanelMode, Surface};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};
use tern_ui::resize::{DragUntilRelease as _, column_edge, row_edge};

use crate::text::t;

mod layout;

pub use layout::{DockResize, LISTING_WIDTH, Layout, MAIN_WIDTH};
use layout::{DraggedExtent, Split};

/// What the workspace gives the docks.
pub trait Host: Sized + 'static {
    fn docks(&self) -> &Docks;
    fn docks_mut(&mut self) -> &mut Docks;
    /// What the panel's size goes by now.
    fn sized_by(&self) -> SizedBy;
    /// How the panel and the drawer are set to show there.
    fn panel_layouts(&self, cx: &App) -> PanelLayouts;
    /// Changes how they show there, and keeps it for the next launch.
    fn change_panel_layouts(
        &mut self,
        change: impl FnOnce(&mut PanelLayouts),
        cx: &mut Context<Self>,
    );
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
    /// What the panel's size goes by, as [`Host::sized_by`] says.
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
            window.viewport_size(),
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
/// and maximize or restore it.
pub fn layout_buttons<H: Host>(host: &H, surface: Surface, cx: &mut Context<H>) -> Div {
    let t = t(cx);
    let panel = host.panel_layouts(cx).get(surface);
    let destination = panel.dock.other();
    let (position_icon, position_label) = match destination {
        Dock::Right => (
            Lucide::PanelRight,
            if host.docks().layout.is_some_and(|layout| layout.compact) {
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
            look::icon_button(position_id, position_icon, position_label).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.change_panel_layouts(|panels| panels.move_to(surface, destination), cx);
                    this.docks_mut().dragged = None;
                    cx.notify();
                },
            )),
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
                this.change_panel_layouts(|panels| panels.set_mode(surface, mode), cx);
                this.docks_mut().dragged = None;
                cx.notify();
            })),
        )
}

/// The `tools` and the `terminal` docked as `layout` says beside the
/// `conversation`, or in its place.
pub fn compose<H: Host>(
    host: &H,
    layout: Layout,
    conversation: Option<AnyElement>,
    tools: Option<AnyElement>,
    terminal: Option<AnyElement>,
    cx: &mut Context<H>,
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
            .child(edge(host, split, cx));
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
fn edge<H: Host>(host: &H, split: Split, cx: &mut Context<H>) -> Stateful<Div> {
    let id = match split.surface {
        Surface::Tools => "tool-panel-edge",
        Surface::Terminal => "terminal-drawer-edge",
    };
    let dragging = host
        .docks()
        .dragged
        .is_some_and(|drag| drag.surface == split.surface);
    let edge = match split.dock {
        Dock::Right => column_edge(id, dragging, cx).left(px(-3.)),
        Dock::Bottom => row_edge(id, dragging, cx),
    };
    let drag = DockResize {
        split,
        sized_by: host.sized_by(),
    };
    edge.drag_until_release(drag)
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if event.click_count() == 2 {
                this.docks_mut().dragged = None;
                this.change_panel_layouts(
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

/// Follows a dock's edge as it is dragged.
pub fn drag_edge<H: Host>(host: &mut H, event: &DragMoveEvent<DockResize>, cx: &mut Context<H>) {
    let drag = event.drag(cx);
    if drag.is_for(&host.sized_by()) {
        let dragged = host.docks().follow(drag, event.event.position);
        host.docks_mut().dragged = Some(dragged);
        cx.notify();
    }
}

/// Keeps the size a drag on a dock's edge left, once
/// [`tern_ui::resize::on_release`] tells that it was let go. One that began beside another
/// thread or page, or with another kind of tab showing, leaves every size as
/// it was.
pub fn end_drag<H: Host>(host: &mut H, drag: &DockResize, window: &Window, cx: &mut Context<H>) {
    host.docks_mut().dragged = None;
    if drag.is_for(&host.sized_by()) {
        let end = host.docks().follow(drag, window.mouse_position());
        host.change_panel_layouts(
            |panels| panels.resize(end.surface, end.dock, end.extent),
            cx,
        );
    }
    cx.notify();
}
