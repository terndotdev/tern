//! A Files tab as the panel beside the conversation lays it out: the tree
//! alone, or under the crumbs of the folder it went to, or beside the file
//! it shows, with the tree's left edge to drag to resize it.
//!
//! The view that holds the tabs, the workspace, reaches it through [`Host`]:
//! the tree of each tab, the file it shows drawn in its pieces, and the room
//! the panel gives it. Reading the folder and the file, and what each tab
//! holds, stay with the host.

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::panel::FilesPanel;

/// What a drag on the edge of the tree beside a file carries.
pub struct FilesPaneResize;

/// The file a Files tab shows beside its tree, drawn in its pieces by the
/// host: what goes at the end of the tab's header, the line on why it cannot
/// show, and the file itself.
pub struct ShownFile {
    /// The controls at the end of the crumbs.
    pub actions: Vec<AnyElement>,
    /// The line over the file on why it cannot show.
    pub notice: Option<AnyElement>,
    /// The file.
    pub body: AnyElement,
    /// The key context the file's keys bind in.
    pub key_context: &'static str,
    /// The focus the file's actions go through, tracked on the file's place.
    pub focus: FocusHandle,
}

/// What the workspace gives a Files tab.
pub trait Host: Sized + 'static {
    /// The tree of the Files tab that took the number `id`, if it is open,
    /// and whether the tab holds a file to show beside it.
    fn files_tree(&self, id: u64) -> Option<(Entity<FilesPanel>, bool)>;
    /// The file the Files tab `id` shows beside its tree, drawn now.
    fn shown_file(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ShownFile>;
    /// How wide the tool panel that shows the tabs is, once it is laid out.
    fn files_tab_room(&self) -> Option<Pixels>;
    /// Whether the edge of the tree beside a file is being dragged.
    fn files_pane_dragged(&self) -> bool;
}

/// A Files tab: the tree alone, or under the crumbs of the folder they went
/// to, or beside the file it shows. None when the tab `id` is not open.
pub fn render<H: Host>(
    host: &mut H,
    id: u64,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    let (panel, holds_file) = host.files_tree(id)?;
    let previewing = panel.read(cx).previewing() && holds_file;
    if !previewing {
        let subheader = panel.update(cx, |panel, cx| panel.render_subheader(Vec::new(), cx));
        return Some(
            v_flex()
                .id(("files-tab", id))
                .size_full()
                .children(subheader)
                .child(div().flex_1().min_h_0().child(panel))
                .into_any_element(),
        );
    }
    let file = host.shown_file(id, window, cx)?;
    let subheader = panel.update(cx, |panel, cx| panel.render_subheader(file.actions, cx));
    // A tool panel made narrower takes from the tree before the file, so
    // the file and its find bar keep room to show.
    let available = host.files_tab_room();
    let (explorer, width) = {
        let panel = panel.read(cx);
        let width = available.map_or(panel.pane_width(), |available| {
            panel.pane_width_within(available)
        });
        (panel.explorer_open(), width)
    };
    let border = cx.theme().border.opacity(0.6);
    let dragging = host.files_pane_dragged();
    let pane = explorer.then(|| {
        div()
            .relative()
            .flex_none()
            .w(width)
            .h_full()
            .border_l_1()
            .border_color(border)
            .child(panel.clone())
            .child(
                // The tree's left edge, dragged to resize it.
                resize_edge("files-pane-edge", dragging, cx)
                    .left(px(-3.))
                    .on_drag(FilesPaneResize, |_, _, _, cx| cx.new(|_| NoDragImage))
                    .on_click(cx.listener(move |this: &mut H, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2
                            && let Some((panel, _)) = this.files_tree(id)
                        {
                            panel.update(cx, |panel, cx| panel.reset_pane_width(cx));
                        }
                    })),
            )
    });
    Some(
        v_flex()
            .id(("files-tab", id))
            .size_full()
            .children(subheader)
            .children(file.notice)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .key_context(file.key_context)
                            .track_focus(&file.focus)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(file.body),
                    )
                    .children(pane),
            )
            .into_any_element(),
    )
}

/// An edge to drag to resize what it borders on its left: a few pixels
/// wide, showing the resize cursor, with a thin line while the pointer is on
/// it or it is dragged, as the panel's own edges are drawn.
fn resize_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .flex()
        .justify_center()
        .top_0()
        .w(px(6.))
        .h_full()
        .cursor_col_resize()
        // Keep presses on the overlap from reaching selectable text behind
        // the edge. The drag and double-click listeners still get the press.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w(px(2.))
                .h_full()
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}

/// What shows under the pointer while the edge is dragged: nothing, as the
/// edge itself moves.
struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
