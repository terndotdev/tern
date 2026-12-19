//! Browsing the user's sent prompts from the composer: the arrows browse
//! only from the text's first line up, or its last line down, as lines show
//! wrapped. The thread view keeps where the browsing is, and
//! `tern_composer::history` what the text becomes.

use gpui_kit::base::input::BufferPoint;
use gpui_kit::component::RopeExt as _;
use gpui_kit::component::input::TextareaState;

/// Whether the caret of `composer` is on its first line shown, or its last
/// when `down`, so an arrow that way browses the sent prompts.
pub fn at_boundary(composer: &TextareaState, down: bool) -> bool {
    let map = composer.display_map();
    if map.display_row_count() <= 1 {
        return true;
    }
    let point = map
        .text()
        .offset_to_point(composer.cursor().min(map.text().len()));
    let row = map
        .buffer_pos_to_display_pos(BufferPoint::new(point.row, point.column))
        .row;
    if down {
        row + 1 == map.display_row_count()
    } else {
        row == 0
    }
}
