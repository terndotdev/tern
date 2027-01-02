//! The finish the renderer's SVG gets, as draw.io draws a diagram: rounded
//! boxes, outlines of one thin width, and small arrowheads.

use super::text;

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

/// The size of the text on a flowchart's edges, and the room kept at each of
/// its sides.
const LABEL_SIZE: f64 = 16.;
const LABEL_PADDING: f64 = 4.;

/// How wide the box behind `line`, on an edge, has to be.
pub(super) fn label_width(line: &str) -> f64 {
    text::width(line, LABEL_SIZE) + 2. * LABEL_PADDING
}

/// `svg`, a flowchart, with the box behind each label on an edge at least as
/// wide as the label. The box is what hides the edge there, and the renderer
/// sizes it for smaller text than it draws, which only narrow letters fit in.
pub(super) fn widen_labels(svg: &str) -> String {
    replace_rects(svg, |tag, after| {
        if !tag.contains("class=\"edge-label-bg\"") {
            return None;
        }
        let (label, _) = after.split_once("</text>")?;
        // Each line is the text of a tag of its own.
        let widest = label
            .split('<')
            .filter_map(|tag| Some(label_width(&unescape(tag.split_once('>')?.1))))
            .fold(0., f64::max);
        let (x, width) = (number(tag, "x")?, number(tag, "width")?);
        (widest > width).then(|| {
            let tag = with_number(tag, "x", x - (widest - width) / 2.);
            with_number(&tag, "width", widest)
        })
    })
}

/// The value of the attribute `name` of `tag`.
pub(super) fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, value) = tag.split_once(&format!(" {name}=\""))?;
    Some(value.split_once('"')?.0)
}

/// The number in the attribute `name` of `tag`.
pub(super) fn number(tag: &str, name: &str) -> Option<f64> {
    attribute(tag, name)?.parse().ok()
}

/// `tag` with `value` in its attribute `name`.
pub(super) fn with_number(tag: &str, name: &str, value: f64) -> String {
    let name = format!(" {name}=\"");
    let Some((before, after)) = tag.split_once(&name) else {
        return tag.to_owned();
    };
    let after = after.split_once('"').map_or("", |(_, after)| after);
    format!("{before}{name}{value}\"{after}")
}

/// Whether `tag` has the class `name`, or one that starts with it when it ends
/// in `-`.
pub(super) fn class<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    attribute(tag, "class")?
        .split(' ')
        .find(|class| *class == name || name.ends_with('-') && class.starts_with(name))
}

/// The text the renderer wrote as `xml`.
fn unescape(xml: &str) -> String {
    xml.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// `svg` with each `<rect>` whose tag holds `marker`, and has no corners of
/// its own, rounded.
fn round_rects(svg: &str, marker: &str) -> String {
    replace_rects(svg, |tag, _| {
        (tag.contains(marker) && !tag.contains("rx=")).then(|| {
            format!(
                "<rect rx=\"{CORNER}\" ry=\"{CORNER}\" {}",
                &tag["<rect ".len()..]
            )
        })
    })
}

/// `svg` with the tag of each `<rect>` replaced by what `replace` makes of it
/// and of the SVG after it, or left as it is on `None`.
fn replace_rects(svg: &str, replace: impl Fn(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(at) = rest.find("<rect ") {
        let (before, tag_and_after) = rest.split_at(at);
        out.push_str(before);
        let end = tag_and_after
            .find('>')
            .map_or(tag_and_after.len(), |end| end + 1);
        let (tag, after) = tag_and_after.split_at(end);
        match replace(tag, after) {
            Some(replaced) => out.push_str(&replaced),
            None => out.push_str(tag),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `svg` with each of its tags, from its name to before its `>`, replaced by
/// what `replace` makes of it, or left as it is on `None`. It gets them in
/// their order, so it can remember what an element comes after.
pub(super) fn map_tags(svg: &str, mut replace: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(svg.len());
    for (at, part) in svg.split('<').enumerate() {
        if at > 0 {
            out.push('<');
        }
        let end = part.find('>').unwrap_or(part.len());
        let (tag, after) = part.split_at(end);
        match replace(tag) {
            Some(replaced) => out.push_str(&replaced),
            None => out.push_str(tag),
        }
        out.push_str(after);
    }
    out
}

/// The style sheet in `svg`.
pub(super) fn sheet(svg: &str) -> Option<&str> {
    let (_, rest) = svg.split_once("<style>")?;
    Some(rest.split_once("</style>")?.0)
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
pub(super) fn with_css(mut svg: String, css: &str) -> String {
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

    /// The boxes behind the labels of `svg`'s edges: their left and right.
    fn gaps(svg: &str) -> Vec<(f64, f64)> {
        svg.split("<rect ")
            .filter(|tag| tag.contains("class=\"edge-label-bg\""))
            .filter_map(|tag| {
                let tag = format!("<rect {tag}");
                let (x, width) = (number(&tag, "x")?, number(&tag, "width")?);
                Some((x, x + width))
            })
            .collect()
    }

    /// The renderer's box for a label of two letters on an edge at 20, and the
    /// label in it.
    fn label(text: &str) -> String {
        format!(
            "<rect x=\"8.8\" y=\"1\" width=\"22.4\" height=\"22\" class=\"edge-label-bg\"/>\n\
             <text x=\"20\" y=\"12\">{text}</text>"
        )
    }

    // The line ran into "있음" and "거절": the box behind them was as wide as
    // two Latin letters.
    #[test]
    fn a_line_stops_short_of_a_korean_label_on_it() {
        assert_eq!(gaps(&widen_labels(&label("있음"))), [(0., 40.)]);
        let lines = "<tspan x=\"20\" dy=\"-0.6em\">네</tspan><tspan x=\"20\">재고 &lt; 1</tspan>";
        let both = widen_labels(&format!("{}{}", label(lines), label("없음")));
        let widest = 2. * 16. + 4. * 9.6 + 8.;
        let [(left, right), second] = gaps(&both)[..] else {
            panic!("both labels keep a box: {both}");
        };
        assert!((right - left - widest).abs() < 0.01, "{left} to {right}");
        assert!((left + right - 40.).abs() < 0.01, "it stays on the middle");
        assert_eq!(second, (0., 40.));
    }

    #[test]
    fn a_label_with_room_to_spare_keeps_its_box() {
        for text in ["i", "&amp;", ""] {
            assert_eq!(widen_labels(&label(text)), label(text));
        }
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
