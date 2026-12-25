use super::{PanelFlags, heading_summary};
use crate::sections::Section;

#[test]
fn the_usage_limits_heading_shows_no_usage() {
    for folded in [true, false] {
        assert_eq!(
            heading_summary(Section::Limits, Some("Claude 42%".into()), folded),
            None
        );
        assert_eq!(
            heading_summary(Section::Git, Some("main".into()), folded),
            Some("main".into())
        );
    }
}

#[test]
fn a_heading_repeats_its_rows_only_while_they_are_folded() {
    for (section, summary) in [
        (Section::Workspace, "This Mac"),
        (Section::Workflows, "Needs review"),
    ] {
        let shown = |folded| heading_summary(section, Some(summary.into()), folded);
        assert_eq!(shown(true).as_deref(), Some(summary));
        assert_eq!(shown(false), None);
    }
}

/// The card open beside a conversation with room for it.
const PINNED: PanelFlags = PanelFlags {
    open: true,
    pinned: true,
    available: true,
    room: true,
};

#[test]
fn unpinning_closes_the_card_at_once() {
    for room in [true, false] {
        let unpinned = PanelFlags { room, ..PINNED }.pin(false);
        assert!(!unpinned.open);
        assert!(!unpinned.pinned);
        assert!(!unpinned.pinned_here());
        assert!(!unpinned.popover_open());
        assert!(!unpinned.transient());
    }
}

#[test]
fn pinning_keeps_the_card_open_pinned() {
    let popover = PanelFlags {
        pinned: false,
        ..PINNED
    };
    assert!(popover.popover_open() && popover.transient());
    let pinned = popover.pin(true);
    assert!(pinned.open && pinned.pinned);
    assert!(pinned.pinned_here());
    assert!(!pinned.popover_open() && !pinned.transient());
}

#[test]
fn a_narrow_conversation_keeps_the_pinned_popover() {
    let narrow = PanelFlags {
        room: false,
        ..PINNED
    };
    assert!(!narrow.pinned_here());
    assert!(narrow.popover_open());
    // It honors the pin, so the pointer leaving does not close it.
    assert!(!narrow.transient());
    // Pinning from a narrow popover keeps it open as that popover.
    let pinned = PanelFlags {
        pinned: false,
        ..narrow
    }
    .pin(true);
    assert!(pinned.popover_open() && !pinned.transient());
}

#[test]
fn opening_after_unpinning_shows_a_popover() {
    let reopened = PanelFlags {
        open: true,
        ..PINNED.pin(false)
    };
    assert!(!reopened.pinned_here());
    assert!(reopened.popover_open());
    assert!(reopened.transient());
}
