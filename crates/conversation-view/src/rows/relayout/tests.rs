use super::{Relayout, relayout};
use crate::rows::Row;

/// A plan row, whose text stands for all that can change in a row.
fn row(id: &'static str, text: &'static str) -> Row {
    Row::Plan {
        id: id.into(),
        markdown: text.into(),
    }
}

#[test]
fn older_rows_leave_the_rows_on_screen_in_place() {
    let old = [row("b", ""), row("c", "")];
    let new = [row("a", ""), row("b", ""), row("c", "")];
    assert_eq!(
        relayout(&old, &new),
        Relayout {
            spliced: Some((0..0, 1)),
            resized: None,
        }
    );
    // The page may change the row it lands before, such as a group it joins,
    // which keeps its place and gets a new height.
    let joined = [row("a", ""), row("b", "more"), row("c", "")];
    assert_eq!(
        relayout(&old, &joined),
        Relayout {
            spliced: Some((0..0, 1)),
            resized: Some(1..2),
        }
    );
}

#[test]
fn a_row_that_only_changed_keeps_its_place() {
    let old = [row("a", ""), row("b", "The")];
    assert_eq!(
        relayout(&old, &[row("a", ""), row("b", "The total")]),
        Relayout {
            spliced: None,
            resized: Some(1..2),
        }
    );
    assert_eq!(
        relayout(&old, &old),
        Relayout {
            spliced: None,
            resized: None,
        }
    );
}

#[test]
fn rows_that_came_and_went_are_spliced() {
    let old = [row("a", ""), row("b", ""), row("d", "")];
    assert_eq!(
        relayout(
            &old,
            &[row("a", ""), row("c", ""), row("e", ""), row("d", "")]
        ),
        Relayout {
            spliced: Some((1..2, 2)),
            resized: None,
        }
    );
    assert_eq!(
        relayout(&old, &[row("a", "")]),
        Relayout {
            spliced: Some((1..3, 0)),
            resized: None,
        }
    );
}
