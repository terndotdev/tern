//! The finish the renderer's SVG gets, as draw.io draws a diagram: rounded
//! boxes, outlines of one thin width, and small arrowheads.

/// The radius of a box's corners.
const CORNER: &str = "6";

/// `svg`, a flowchart, with rounded boxes and outlines of one width.
pub(super) fn flowchart(svg: String) -> String {
    let svg = with_css(
        svg,
        ".node rect, .node polygon, .node path, .node circle, .node ellipse \
         { stroke-width: 1.5px; }",
    );
    // Only the nodes' boxes: the labels' backgrounds stay square.
    match svg.find("<g class=\"nodes\">") {
        Some(nodes) => {
            let (head, tail) = svg.split_at(nodes);
            let rounded = format!("<rect rx=\"{CORNER}\" ry=\"{CORNER}\" x=");
            format!("{head}{}", tail.replace("<rect x=", &rounded))
        }
        None => svg,
    }
}

/// `svg`, a sequence diagram, with rounded actors, thin lines and
/// arrowheads the size of a flowchart's.
pub(super) fn sequence(svg: String) -> String {
    let svg = with_css(
        svg,
        "rect.actor { stroke-width: 1.5px; } \
         .messageLine0, .messageLine1 { stroke-width: 1.5px; }",
    );
    // The arrowheads were sized by the line's width, twice a flowchart's.
    let svg = svg
        .replace(
            "markerWidth=\"12\" markerHeight=\"12\" orient=\"auto\">",
            "markerWidth=\"8\" markerHeight=\"8\" orient=\"auto\" markerUnits=\"userSpaceOnUse\">",
        )
        .replace(
            "rx=\"3\" ry=\"3\"",
            &format!("rx=\"{CORNER}\" ry=\"{CORNER}\""),
        );
    round_rects(&svg, "class=\"note\"")
}

/// `svg` with each `<rect>` whose tag holds `marker`, and has no corners of
/// its own, rounded.
fn round_rects(svg: &str, marker: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(at) = rest.find("<rect ") {
        let (before, tag_and_after) = rest.split_at(at);
        out.push_str(before);
        let end = tag_and_after
            .find('>')
            .map_or(tag_and_after.len(), |end| end + 1);
        let (tag, after) = tag_and_after.split_at(end);
        if tag.contains(marker) && !tag.contains("rx=") {
            out.push_str(&format!("<rect rx=\"{CORNER}\" ry=\"{CORNER}\" "));
            out.push_str(&tag["<rect ".len()..]);
        } else {
            out.push_str(tag);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `svg` with `css` at the end of its style sheet, where it wins over the
/// renderer's own rules. Without a style sheet it is left as it is.
fn with_css(mut svg: String, css: &str) -> String {
    if let Some(end) = svg.find("</style>") {
        svg.insert_str(end, &format!("\n{css}\n"));
    }
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_gets_small_arrowheads_and_rounded_boxes() {
        let svg = "<style>.a {}</style><defs><marker id=\"arrow-filled\" refX=\"10\" \
                   markerWidth=\"12\" markerHeight=\"12\" orient=\"auto\"></marker></defs>\
                   <rect x=\"0\" rx=\"3\" ry=\"3\" class=\"actor actor-box\"/>\
                   <rect x=\"5\" class=\"note\"/><rect x=\"9\" class=\"other\"/>"
            .to_owned();
        let svg = sequence(svg);
        assert!(svg.contains(
            "markerWidth=\"8\" markerHeight=\"8\" orient=\"auto\" markerUnits=\"userSpaceOnUse\">"
        ));
        assert!(svg.contains("<rect x=\"0\" rx=\"6\" ry=\"6\" class=\"actor actor-box\"/>"));
        assert!(svg.contains("<rect rx=\"6\" ry=\"6\" x=\"5\" class=\"note\"/>"));
        assert!(svg.contains("<rect x=\"9\" class=\"other\"/>"));
        assert!(svg.contains("rect.actor { stroke-width: 1.5px; }"));
        assert!(svg.find("stroke-width: 1.5px") < svg.find("</style>"));
    }

    #[test]
    fn a_flowchart_rounds_its_boxes_and_not_its_labels() {
        let svg =
            "<style></style><g class=\"edgeLabels\"><rect x=\"1\" class=\"edge-label-bg\"/></g>\
                   <g class=\"nodes\"><g class=\"node\"><rect x=\"2\"/></g></g>"
                .to_owned();
        let svg = flowchart(svg);
        assert!(svg.contains("<rect x=\"1\" class=\"edge-label-bg\"/>"));
        assert!(svg.contains("<rect rx=\"6\" ry=\"6\" x=\"2\"/>"));
    }

    #[test]
    fn svg_without_a_style_sheet_is_left_as_it_is() {
        assert_eq!(with_css("<svg/>".to_owned(), ".a {}"), "<svg/>");
    }
}
