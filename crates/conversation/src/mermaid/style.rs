//! The finish the renderer's SVG gets, as draw.io draws a diagram: rounded
//! boxes, outlines of one thin width, and small arrowheads.

/// The radius of a box's corners.
const CORNER: &str = "6";

/// How far short of its port a routed edge's line stops, inside its
/// arrowhead.
pub(super) const INSET: f64 = 5.;

/// The renderer's arrowheads, as an edge names them.
pub(super) const END_ARROW: &str = "url(#arrow_point)";
pub(super) const START_ARROW: &str = "url(#arrow_point_start)";

/// The arrowheads of a routed edge, whose line stops [`INSET`] short.
pub(super) const END_ARROW_INSET: &str = "url(#tern-arrow)";
pub(super) const START_ARROW_INSET: &str = "url(#tern-arrow-start)";

/// An arrowhead as draw.io draws one: longer than wide, its tip sharp and
/// its back notched, filled with no outline, so nothing is cut off at the
/// edge of its box. `ref_x` is where on it the line's end falls; the tip
/// is at 9.
fn arrowhead(id: &str, ref_x: f64) -> String {
    format!(
        "<marker id=\"{id}\" viewBox=\"0 0 10 8\" refX=\"{ref_x}\" refY=\"4\" markerWidth=\"10\" \
         markerHeight=\"8\" orient=\"auto-start-reverse\" markerUnits=\"userSpaceOnUse\">\
         <path d=\"M 0 0.5 L 9 4 L 0 7.5 L 2 4 z\" style=\"stroke: none\"/></marker>"
    )
}

/// `svg` with all its text in `families`. The renderer names a font for some
/// of the text only, and what it leaves out would be in a serif one. Its rules
/// for a class of text, which have the same families, go before this one.
pub(super) fn font(svg: String, families: &str) -> String {
    with_css(svg, &format!("text {{ font-family: {families}; }}"))
}

/// `svg`, a flowchart, with rounded boxes, outlines of one width and sharp
/// arrowheads.
pub(super) fn flowchart(svg: String) -> String {
    // The renderer's arrowheads are outlined squares of 8px whose stroke
    // is cut at the tip. An edge it draws ends at its port, so its head's
    // tip stays there; a routed edge's stops short, so its head reaches.
    let svg = replace_marker(svg, "arrow_point", &arrowhead("arrow_point", 9.));
    let svg = replace_marker(
        svg,
        "arrow_point_start",
        &arrowhead("arrow_point_start", 9.),
    );
    let svg = match svg.find("</defs>") {
        Some(end) => {
            let mut svg = svg;
            let inset = 9. - INSET;
            svg.insert_str(
                end,
                &format!(
                    "{}{}",
                    arrowhead("tern-arrow", inset),
                    arrowhead("tern-arrow-start", inset)
                ),
            );
            svg
        }
        None => svg,
    };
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

/// `svg` with `color` behind all of it.
pub(super) fn on_background(mut svg: String, color: &str) -> String {
    let Some(start) = svg.find("<svg") else {
        return svg;
    };
    let Some(end) = svg[start..].find('>').map(|at| start + at + 1) else {
        return svg;
    };
    // The picture can start at another point than 0, 0.
    let origin = svg[start..end]
        .split_once("viewBox=\"")
        .map(|(_, rest)| rest);
    let mut origin = origin.unwrap_or_default().split([' ', '"']);
    let mut next = || origin.next().filter(|at| !at.is_empty()).unwrap_or("0");
    let (x, y) = (next(), next());
    let behind = format!(
        "\n<rect x=\"{x}\" y=\"{y}\" width=\"100%\" height=\"100%\" \
         style=\"fill: {color}; stroke: none\"/>"
    );
    svg.insert_str(end, &behind);
    svg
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

/// `svg` with the marker `id` replaced by `marker`. Without one it is left
/// as it is.
fn replace_marker(mut svg: String, id: &str, marker: &str) -> String {
    let Some(start) = svg.find(&format!("<marker id=\"{id}\"")) else {
        return svg;
    };
    let Some(end) = svg[start..]
        .find("</marker>")
        .map(|at| start + at + "</marker>".len())
    else {
        return svg;
    };
    svg.replace_range(start..end, marker);
    svg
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
    fn a_background_starts_where_the_picture_does() {
        let behind = |tag: &str| on_background(format!("<?xml?>\n{tag}<g/></svg>"), "#101010");
        let svg = behind("<svg width=\"40\" viewBox=\"-50 -10.5 40 30\">");
        let rect = "<rect x=\"-50\" y=\"-10.5\" width=\"100%\" height=\"100%\" \
                    style=\"fill: #101010; stroke: none\"/><g/></svg>";
        assert!(svg.ends_with(rect), "{svg}");
        assert!(behind("<svg width=\"40\">").contains("<rect x=\"0\" y=\"0\" "));
        assert_eq!(on_background("no picture".into(), "#101010"), "no picture");
    }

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
    fn a_flowchart_gets_sharp_arrowheads_with_no_outline() {
        let svg =
            "<style></style><defs><marker id=\"arrow_point\" viewBox=\"0 0 10 10\" refX=\"10\">\
                   <path d=\"M 0 0 L 10 5 L 0 10 z\"/></marker><marker id=\"arrow_point_start\">\
                   <path d=\"M 0 5 L 10 10 L 10 0 z\"/></marker><marker id=\"arrow_cross\">\
                   <path d=\"M 1 1 L 10 10\" stroke-width=\"2\"/></marker></defs>"
                .to_owned();
        let svg = flowchart(svg);
        assert!(!svg.contains("M 0 0 L 10 5 L 0 10 z"));
        assert!(!svg.contains("M 0 5 L 10 10 L 10 0 z"));
        assert!(svg.contains("<marker id=\"arrow_point\" viewBox=\"0 0 10 8\" refX=\"9\""));
        assert!(svg.contains("<marker id=\"tern-arrow\" viewBox=\"0 0 10 8\" refX=\"4\""));
        assert!(svg.contains("<marker id=\"tern-arrow-start\""));
        assert_eq!(svg.matches("style=\"stroke: none\"").count(), 4);
        // A cross is drawn with lines, so it keeps its outline.
        assert!(svg.contains("<path d=\"M 1 1 L 10 10\" stroke-width=\"2\"/>"));
    }

    #[test]
    fn svg_without_a_style_sheet_is_left_as_it_is() {
        assert_eq!(with_css("<svg/>".to_owned(), ".a {}"), "<svg/>");
    }
}
