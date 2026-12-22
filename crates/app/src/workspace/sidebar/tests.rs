use super::{FooterRow, Shown, footer_row};

#[test]
fn the_footer_trades_its_icons_for_back_on_the_pages() {
    assert_eq!(footer_row(Shown::Thread), Some(FooterRow::Icons));
    assert_eq!(footer_row(Shown::Archive), Some(FooterRow::Back));
    assert_eq!(footer_row(Shown::PullRequests), Some(FooterRow::Back));
    assert_eq!(footer_row(Shown::Issues), Some(FooterRow::Back));
    // Settings draws its own sidebar, with its own way back.
    assert_eq!(footer_row(Shown::Settings), None);
}
