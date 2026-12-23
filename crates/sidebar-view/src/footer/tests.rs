use super::{BottomRow, Shown, bottom_row};

#[test]
fn the_footer_trades_its_icons_for_back_on_the_pages() {
    assert_eq!(bottom_row(Shown::Thread), Some(BottomRow::Icons));
    assert_eq!(bottom_row(Shown::Archive), Some(BottomRow::Back));
    assert_eq!(bottom_row(Shown::PullRequests), Some(BottomRow::Back));
    assert_eq!(bottom_row(Shown::Issues), Some(BottomRow::Back));
    // Settings draws its own sidebar, with its own way back.
    assert_eq!(bottom_row(Shown::Settings), None);
}
