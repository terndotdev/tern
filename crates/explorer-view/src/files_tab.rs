//! A Files tab as the panel beside the conversation lays it out: the tree
//! alone, or under the crumbs of the folder it went to, or beside the file
//! it shows, with the tree's left edge to drag to resize it.
//!
//! The app gives it the tree and the file as a [`FilesTab`]. Reading the folder and
//! the file, and what each tab holds, stay with the app.

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use tern_ui::resize::{DragUntilRelease as _, column_edge};

use crate::panel::FilesPanel;

/// What a drag on the edge of the tree beside a file carries.
#[derive(Clone)]
pub struct FilesPaneResize;

/// The file a Files tab shows beside its tree, drawn in its pieces by the
/// app: what goes at the end of the tab's header, the lines under it on what
/// went wrong, and the file itself.
pub struct ShownFile {
    /// The controls at the end of the crumbs.
    pub actions: Vec<AnyElement>,
    /// The lines over the file on what went wrong.
    pub notice: Option<AnyElement>,
    /// The file.
    pub body: AnyElement,
    /// The key context the file's keys bind in.
    pub key_context: &'static str,
    /// The focus the file's actions go through, tracked on the file's place.
    pub focus: FocusHandle,
}

/// What a Files tab shows.
pub struct FilesTab {
    /// The number the tab took.
    pub id: u64,
    pub tree: Entity<FilesPanel>,
    /// The file beside the tree, if it shows one there.
    pub file: Option<ShownFile>,
    /// How wide the tool panel is, once it is laid out.
    pub room: Option<Pixels>,
    /// Whether the edge of the tree beside a file is being dragged.
    pub dragged: bool,
}

/// A Files tab: the tree alone, or under the crumbs of the folder they went
/// to, or beside the file it shows.
pub fn render(shown: FilesTab, cx: &mut App) -> AnyElement {
    let FilesTab {
        id,
        tree: panel,
        file,
        room: available,
        dragged: dragging,
    } = shown;
    let Some(file) = file else {
        let subheader = panel.update(cx, |panel, cx| panel.render_subheader(Vec::new(), cx));
        return v_flex()
            .id(("files-tab", id))
            .size_full()
            .children(subheader)
            .child(div().flex_1().min_h_0().child(panel))
            .into_any_element();
    };
    let subheader = panel.update(cx, |panel, cx| panel.render_subheader(file.actions, cx));
    // A tool panel made narrower takes from the tree before the file, so
    // the file and its find bar keep room to show.
    let (explorer, width) = {
        let panel = panel.read(cx);
        let width = available.map_or(panel.pane_width(), |available| {
            panel.pane_width_within(available)
        });
        (panel.explorer_open(), width)
    };
    let border = cx.theme().border.opacity(0.6);
    let pane = explorer.then(|| {
        let tree = panel.clone();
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
                column_edge("files-pane-edge", dragging, cx)
                    .left(px(-3.))
                    .drag_until_release(FilesPaneResize)
                    .on_click(move |event, _, cx| {
                        if event.click_count() == 2 {
                            tree.update(cx, |tree, cx| tree.reset_pane_width(cx));
                        }
                    }),
            )
    });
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
        .into_any_element()
}
