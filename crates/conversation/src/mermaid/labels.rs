//! Labels that the renderer lets something else run through or lie over.

use selkie::diagrams::DiagramType;

use super::Palette;
use super::style::{attribute, class, map_tags, number, with_css, with_number};

/// The room above the cards in a column of a board, for one line.
const HEADING: f64 = 25.;

/// How much further down a person's name has to be to clear the picture above
/// it.
const BELOW_PICTURE: f64 = 8.;

/// `svg`, a diagram of `kind`, with nothing over its labels, where moving a
/// label or putting something behind it does that. `palette` has the color
/// behind the diagram.
pub(super) fn clear(kind: DiagramType, svg: String, palette: &Palette) -> String {
    let background = &palette.background;
    // Around the letters of a label, where a line would run through them.
    let around = format!(
        "{{ paint-order: stroke; stroke: {background}; stroke-width: 4px; \
         stroke-linejoin: round; }}"
    );
    match kind {
        DiagramType::Sequence => numbers(&svg),
        DiagramType::Kanban => headings(&svg),
        DiagramType::Class => with_css(
            svg,
            &format!(".relation-label, .cardinality-label {around}"),
        ),
        DiagramType::Er => {
            let css =
                format!(".relationship-label-background {{ fill: {background}; opacity: 1; }}");
            with_css(svg, &css)
        }
        DiagramType::C4 => with_css(
            names(&svg, &palette.text),
            &format!(".c4-rel-label, .c4-rel-technology {around}"),
        ),
        _ => svg,
    }
}

/// `svg`, a sequence diagram, with a badge behind the number of each message.
/// The renderer hangs a circle on a line with no length, which is not drawn,
/// and which a number of two digits would not fit in.
fn numbers(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    for (at, part) in svg.split('<').enumerate() {
        if at > 0 {
            if let Some(badge) = badge(part) {
                out.push_str(&badge);
            }
            out.push('<');
        }
        out.push_str(part);
    }
    out
}

/// The badge behind the number that `text`, a tag and what it holds, says.
fn badge(text: &str) -> Option<String> {
    let (tag, digits) = text.split_once('>')?;
    class(tag, "sequenceNumber")?;
    let (x, y) = (number(tag, "x")?, number(tag, "y")?);
    // A digit is about 7 wide and 9 high at the 12 the renderer writes it in,
    // and `y` is where it stands.
    let height = 16.;
    let width = (digits.len() as f64 * 7. + 6.).max(height);
    Some(format!(
        "<rect class=\"sequence-number\" x=\"{}\" y=\"{}\" width=\"{width}\" \
         height=\"{height}\" rx=\"{}\"/>",
        x - width / 2.,
        y - 4.5 - height / 2.,
        height / 2.,
    ))
}

/// `svg`, a board, with the name of each column in the room above its cards.
/// The renderer writes one line so low that the first card covers half of it.
fn headings(svg: &str) -> String {
    map_tags(svg, |tag| {
        class(tag, "section-label")?;
        // It is what one line is lined up by. More lines have the room.
        attribute(tag, "dominant-baseline")?;
        Some(with_number(tag, "y", HEADING / 2.))
    })
}

/// `svg`, a C4 diagram, with the picture of a person in the color of text, and
/// with their name, and what is under it, clear of it. The renderer's own is a
/// white one on blue, in pixels.
fn names(svg: &str, text: &str) -> String {
    let mut below = false;
    map_tags(svg, |tag| {
        if tag.starts_with("g ") {
            below = false;
        } else if tag.starts_with("image ") {
            below = true;
            // It is 48 wide and high.
            let (x, y) = (number(tag, "x")?, number(tag, "y")?);
            return Some(format!(
                "circle class=\"c4-person\" cx=\"{}\" cy=\"{}\" r=\"9\" fill=\"{text}\"/>\
                 <path d=\"M{},{} v-3 a12,12 0 0 1 12,-12 h8 a12,12 0 0 1 12,12 v3 Z\" \
                 fill=\"{text}\"/",
                x + 24.,
                y + 15.,
                x + 8.,
                y + 43.,
            ));
        }
        let name = class(tag, "c4-").filter(|_| below)?;
        matches!(name, "c4-label" | "c4-technology" | "c4-description").then_some(())?;
        Some(with_number(tag, "y", number(tag, "y")? + BELOW_PICTURE))
    })
}

#[cfg(test)]
mod tests {
    use super::super::{render, tests::palette};
    use super::*;

    fn drawn(source: &str) -> String {
        render(source, &palette(true)).unwrap_or_else(|| panic!("{source} draws"))
    }

    /// The tags with the class `name`, in their order.
    fn tags<'a>(svg: &'a str, name: &str) -> Vec<&'a str> {
        svg.split('<')
            .filter_map(|part| Some(part.split_once('>')?.0))
            .filter(|tag| class(tag, name).is_some())
            .collect()
    }

    // The line of the arrow ran through them, with nothing between.
    #[test]
    fn a_messages_number_is_on_a_badge_as_wide_as_it_is() {
        let messages = "  A->>B: hi\n".repeat(10);
        let svg = drawn(&format!("sequenceDiagram\n  autonumber\n{messages}"));
        let badges: Vec<(Option<f64>, &str)> = svg
            .split("<rect ")
            .filter(|rest| rest.starts_with("class=\"sequence-number\""))
            .filter_map(|rest| {
                let said = rest.split_once("<text ")?.1.split_once('>')?.1;
                Some((number(rest, "width"), said.split_once('<')?.0))
            })
            .collect();
        assert_eq!(badges.len(), 10);
        assert_eq!(badges[0], (Some(16.), "1"));
        assert_eq!(badges[9], (Some(20.), "10"));
    }

    #[test]
    fn a_line_stops_around_the_label_on_it() {
        for (source, labels) in [
            (
                "classDiagram\n  A \"1\" --> \"2\" B : asks",
                ".relation-label, .cardinality-label { paint-order: stroke; stroke: #080809;",
            ),
            (
                "C4Context\n  Person(a, \"A\")\n  System(b, \"B\")\n  Rel(a, b, \"asks\", \"web\")",
                ".c4-rel-label, .c4-rel-technology { paint-order: stroke; stroke: #080809;",
            ),
            // Its box let the line through.
            (
                "erDiagram\n  A ||--o{ B : asks",
                ".relationship-label-background { fill: #080809; opacity: 1; }",
            ),
        ] {
            assert!(drawn(source).contains(labels), "{source}");
        }
    }

    // The first card covered the lower half of it.
    #[test]
    fn a_columns_name_is_above_its_cards() {
        let svg = drawn("kanban\n  todo[To do]\n    a[Write]\n  done[Done]\n    b[Read]");
        let names = tags(&svg, "section-label");
        assert_eq!(names.len(), 2);
        for name in names {
            assert_eq!(number(name, "y"), Some(12.5));
        }
        // The cards start where the room for the names ends.
        assert_eq!(svg.matches(&format!(", {HEADING})")).count(), 2);
    }

    // The picture of a person covered the top of the name.
    #[test]
    fn a_persons_name_is_below_their_picture() {
        let svg =
            drawn("C4Context\n  Person(u, \"User\", \"orders\")\n  System(s, \"Shop\", \"sells\")");
        let y = |tag: &str| number(tag, "y").unwrap_or_else(|| panic!("{tag} is somewhere"));
        let pictures = tags(&svg, "c4-person");
        assert_eq!(pictures.len(), 1);
        let head = number(pictures[0], "cy").unwrap_or_else(|| panic!("a head is somewhere"));
        let names = tags(&svg, "c4-label");
        let kinds = tags(&svg, "c4-type");
        // Letters of 14 are about 11 above the line they stand on.
        assert!(y(names[0]) - 11. > head + 28.);
        // Without a picture, the name stays under the kind.
        assert_eq!(y(names[1]) - y(kinds[1]), 16.);
    }
}
