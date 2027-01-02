//! Where the keys go back to as pages close, whichever closes first.

use super::*;

/// The pages, the lowest first.
const LOW: u32 = 0;
const MIDDLE: u32 = 1;
const TOP: u32 = 2;

/// Opens one page after another, each while the keys are where it says: at a name, which is
/// on a page or on none.
fn open(pages: &[(u32, &'static str, Option<u32>)]) -> Layers<u32, &'static str> {
    let mut layers = Layers::new();
    let order = [LOW, MIDDLE, TOP];
    for (page, focus, on) in pages {
        let before = Before {
            focus: *focus,
            on: *on,
        };
        layers.opened(*page, Some(before), &order);
    }
    layers
}

/// Three pages, each opened with the keys on the one before.
fn stacked() -> Layers<u32, &'static str> {
    open(&[
        (LOW, "composer", None),
        (MIDDLE, "low", Some(LOW)),
        (TOP, "middle", Some(MIDDLE)),
    ])
}

/// Closes `gone` in one step, and says where the keys were before.
fn close(layers: &mut Layers<u32, &'static str>, gone: &[u32]) -> Option<&'static str> {
    layers.keep(|page| !gone.contains(&page));
    let left = layers.left.take()?;
    left.map(|before| before.focus)
}

#[test]
fn each_page_goes_back_to_the_one_before() {
    let mut layers = stacked();
    assert_eq!(close(&mut layers, &[TOP]), Some("middle"));
    assert_eq!(close(&mut layers, &[MIDDLE]), Some("low"));
    assert_eq!(close(&mut layers, &[LOW]), Some("composer"));
    assert_eq!(close(&mut layers, &[LOW]), None, "it was closed");
}

#[test]
fn a_page_that_goes_from_under_others_hands_on_where_they_go_back_to() {
    let mut layers = stacked();
    close(&mut layers, &[MIDDLE]);
    assert_eq!(close(&mut layers, &[TOP]), Some("low"));
    let mut layers = stacked();
    close(&mut layers, &[LOW]);
    assert_eq!(close(&mut layers, &[TOP]), Some("middle"));
    assert_eq!(close(&mut layers, &[MIDDLE]), Some("composer"));
    // Both at once, in one step or in two.
    let mut layers = stacked();
    close(&mut layers, &[LOW, MIDDLE]);
    assert_eq!(close(&mut layers, &[TOP]), Some("composer"));
    let mut layers = stacked();
    close(&mut layers, &[MIDDLE]);
    close(&mut layers, &[LOW]);
    assert_eq!(close(&mut layers, &[TOP]), Some("composer"));
}

#[test]
fn pages_that_close_together_go_back_to_what_was_before_the_lowest() {
    assert_eq!(close(&mut stacked(), &[MIDDLE, TOP]), Some("low"));
    assert_eq!(close(&mut stacked(), &[LOW, MIDDLE, TOP]), Some("composer"));
}

// The keys were in the sidebar, which stays as the page under it goes.
#[test]
fn a_page_that_opened_with_the_keys_elsewhere_goes_back_there() {
    let mut layers = open(&[(LOW, "composer", None), (TOP, "sidebar", None)]);
    close(&mut layers, &[LOW]);
    assert_eq!(close(&mut layers, &[TOP]), Some("sidebar"));
}

#[test]
fn a_page_that_opens_under_another_lies_under_it() {
    let mut layers = open(&[(TOP, "composer", None), (LOW, "top", Some(TOP))]);
    let order: Vec<_> = layers.open.iter().map(|(page, _)| *page).collect();
    assert_eq!(order, [LOW, TOP]);
    assert_eq!(close(&mut layers, &[LOW]), Some("top"));
    assert_eq!(close(&mut layers, &[TOP]), Some("composer"));

    // The one over it can go first.
    let mut layers = open(&[(TOP, "composer", None), (LOW, "top", Some(TOP))]);
    close(&mut layers, &[TOP]);
    assert_eq!(close(&mut layers, &[LOW]), Some("composer"));
}
