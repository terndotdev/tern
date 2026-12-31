//! The colors the renderer gives a diagram whatever the theme: a class is
//! lavender, and text is black in the dark theme too.
//!
//! Boxes, lines and the text on them get the palette, as a flowchart's. Where
//! a color tells parts from each other, as a pie's slices or a board's
//! columns, it stays, and the text on it gets the one of the palette's text
//! and background that reads better there.

use std::collections::HashMap;

use selkie::diagrams::DiagramType;
use selkie::render::svg::Color;

use super::Palette;
use super::style::{attribute, number, with_css};

/// How much of its color a pie's slice shows, the renderer's own
/// `pie_opacity`.
const SLICE: f64 = 0.7;

/// The least contrast of text that is easy to read, from WCAG 2.
const READABLE: f64 = 4.5;

/// `svg`, a diagram of `kind`, in `palette`'s colors.
pub(super) fn finish(kind: DiagramType, svg: String, palette: &Palette) -> String {
    let ink = Ink::of(palette);
    let Palette {
        text,
        line,
        background,
        fill,
        border,
        group,
        ..
    } = palette;
    let svg = match kind {
        DiagramType::Sequence => numbers(&stretches(&svg, &ink)),
        DiagramType::Pie => slices(&svg, &ink),
        DiagramType::Journey => tasks(&svg, &ink),
        DiagramType::Treemap => parts(&svg, &ink),
        DiagramType::C4 => elements(&svg, &ink),
        // These win over the rules added here, which have their order.
        DiagramType::Gantt => svg.replace(" !important", ""),
        _ => svg,
    };
    let fills = fills(&svg);
    let on = |cell: &str, words: &str| ink.on_numbered(&fills, cell, words);
    let css = match kind {
        DiagramType::Sequence => format!(
            ".labelText, .sequence-number {{ fill: {text}; }} \
             .sequenceNumber {{ fill: {background}; }}"
        ),
        DiagramType::State => format!(
            ".state-title, .state-label {{ fill: {text}; }} \
             .state-composite-inner-alt {{ fill: {group}; }}"
        ),
        DiagramType::Class => format!(
            ".class-box-bg {{ fill: {fill}; }} \
             .class-box, .class-divider {{ stroke: {border}; }} \
             .note-box {{ fill: {group}; stroke: {border}; }} \
             .class-node text, .relation-label, .cardinality-label, .note-text \
             {{ fill: {text}; }} \
             .relation, marker path, marker circle {{ stroke: {line}; }} \
             #composition-start path, #composition-end path {{ fill: {line}; }} \
             #inheritance-start path, #inheritance-end path, \
             #lollipop-start circle, #lollipop-end circle {{ fill: {background}; }}"
        ),
        DiagramType::Er => format!(".relationship-label {{ fill: {text}; }}"),
        DiagramType::Requirement => format!(
            ".requirement-type, .requirement-name, .element-type, .element-name, \
             .relationship-label {{ fill: {text}; }} \
             .relationship-label-bg {{ fill: {background}; }}"
        ),
        // A branch's name is on a box in the middle of light and dark, on which
        // nothing reads well.
        DiagramType::Git => (0..8)
            .map(|branch| {
                format!(
                    ".label{branch} {{ fill: {fill}; stroke: {border}; }} \
                     .branch-label{branch} {{ fill: {text}; }} "
                )
            })
            .collect(),
        DiagramType::Packet => format!(
            ".packetBlock {{ fill: {fill}; stroke: {border}; }} \
             .packetLabel, .packetTitle, .packetByte.start, .packetByte.end \
             {{ fill: {text}; }}"
        ),
        DiagramType::Architecture => format!(
            ".architecture-services text, .architecture-groups text {{ fill: {text}; }} \
             .architecture-edges .edge {{ stroke: {line}; }} \
             .architecture-edges .arrow {{ fill: {line}; }} \
             .architecture-groups .node-bkg {{ stroke: {border}; }}"
        ),
        DiagramType::Sankey => format!(".node-labels text {{ fill: {text}; }}"),
        DiagramType::Pie => format!(".pieTitleText, .legend text {{ fill: {text}; }}"),
        DiagramType::Journey => {
            format!(".activity-line {{ stroke: {line}; }} #arrowhead path {{ fill: {line}; }}")
        }
        DiagramType::C4 => format!(
            ".c4-title, .c4-boundary-label, .c4-boundary-type, .c4-rel-label, \
             .c4-rel-technology {{ fill: {text}; }} \
             .c4-relationship, .c4-boundary {{ stroke: {line}; }} \
             #c4-arrow path, #c4-arrow-reverse path {{ fill: {line}; }}"
        ),
        DiagramType::Gantt => [
            on("task", ".taskText#"),
            on("active", ".activeText#"),
            on("done", ".doneText#"),
            on("crit", ".critText#"),
            on("activeCrit", ".activeCritText#"),
            on("doneCrit", ".doneCritText#"),
            format!(".vertText {{ fill: {text}; }} "),
            // Beside its bar, where that is too short for it.
            (0..4)
                .map(|section| format!(".taskTextOutside{section} {{ fill: {text}; }} "))
                .collect(),
        ]
        .concat(),
        DiagramType::Timeline | DiagramType::Mindmap => on("section-", ".section-# text"),
        DiagramType::Kanban => {
            let card = fills
                .iter()
                .find(|(selector, _)| selector == ".kanban-item")
                .map_or(text.as_str(), |(_, card)| ink.on(card));
            on("section-", ".section-# .section-label")
                + &format!(".kanban-label {{ fill: {card}; }}")
        }
        _ => return svg,
    };
    with_css(svg, &css)
}

/// The palette's colors for text.
struct Ink<'a> {
    colors: [(&'a str, Color); 2],
}

impl<'a> Ink<'a> {
    fn of(palette: &'a Palette) -> Self {
        let color = |hex: &'a str| (hex, Color::parse(hex).unwrap_or(Color::rgb(0, 0, 0)));
        Self {
            colors: [color(&palette.text), color(&palette.background)],
        }
    }

    /// The one that reads better on `cell`.
    fn on(&self, cell: &Color) -> &'a str {
        let [text, background] = &self.colors;
        if contrast(&background.1, cell) > contrast(&text.1, cell) {
            background.0
        } else {
            text.0
        }
    }

    fn background(&self) -> &Color {
        &self.colors[1].1
    }

    /// The rules for the text on each of the classes `cell` with a number,
    /// whose colors are in `fills`. `words` selects the text, with `#` for the
    /// number.
    fn on_numbered(&self, fills: &[(String, Color)], cell: &str, words: &str) -> String {
        fills
            .iter()
            .filter_map(|(selector, color)| {
                let number = selector.strip_prefix('.')?.strip_prefix(cell)?;
                // The shapes in it may be named with it, as in a mind map.
                let number = number.strip_suffix(" rect").unwrap_or(number);
                let digits = number.strip_prefix('-').unwrap_or(number);
                let counts = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
                (counts || number == "root").then(|| {
                    let words = words.replace('#', number);
                    format!("{words} {{ fill: {}; }} ", self.on(color))
                })
            })
            .collect()
    }
}

/// The contrast of `a` and `b`, as WCAG 2 counts it: from 1 to 21.
fn contrast(a: &Color, b: &Color) -> f64 {
    let (a, b) = (a.luminance(), b.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, `opacity` of it, over `under`.
fn blend(under: &Color, color: &Color, opacity: f64) -> Color {
    let opacity = opacity * color.a;
    let mix = |under: u8, over: u8| {
        (f64::from(under) * (1. - opacity) + f64::from(over) * opacity).round() as u8
    };
    Color::rgb(
        mix(under.r, color.r),
        mix(under.g, color.g),
        mix(under.b, color.b),
    )
}

/// `value` as a color. The renderer reads all it writes but `hsl()`.
fn color(value: &str) -> Option<Color> {
    let value = value.trim();
    let Some(hsl) = value.strip_prefix("hsl(") else {
        return Color::parse(value);
    };
    let mut parts = hsl
        .trim_end_matches(')')
        .split(',')
        .map(|part| part.trim().trim_end_matches('%').parse().ok());
    Some(Color::from_hsl(
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ))
}

/// The fill each selector of `svg`'s style sheet sets, in its order.
fn fills(svg: &str) -> Vec<(String, Color)> {
    let sheet = svg
        .split_once("<style>")
        .and_then(|(_, rest)| rest.split_once("</style>"))
        .map_or("", |(sheet, _)| sheet);
    let mut fills = Vec::new();
    for rule in sheet.split('}') {
        let Some((selectors, declarations)) = rule.split_once('{') else {
            continue;
        };
        let fill = declarations
            .split(';')
            .filter_map(|declaration| declaration.split_once(':'))
            .find(|(name, _)| name.trim() == "fill")
            .and_then(|(_, value)| color(value));
        if let Some(fill) = fill {
            let selectors = selectors.split(',').map(|selector| selector.trim());
            fills.extend(selectors.map(|selector| (selector.to_owned(), fill.clone())));
        }
    }
    fills
}

/// `svg` with each `<text>` filled with what `fill` says for its tag. It gets
/// the tags of all elements, in their order, so it can remember the cell that
/// a text is on.
fn fill_texts<'a>(svg: &str, mut fill: impl FnMut(&str) -> Option<&'a str>) -> String {
    let mut out = String::with_capacity(svg.len());
    for (at, part) in svg.split('<').enumerate() {
        if at > 0 {
            out.push('<');
        }
        let end = part.find('>').unwrap_or(part.len());
        let (tag, after) = part.split_at(end);
        match fill(tag).filter(|_| tag.starts_with("text ")) {
            Some(color) if tag.contains(" style=\"") => {
                let style = format!(" style=\"fill: {color}; ");
                out.push_str(&tag.replacen(" style=\"", &style, 1));
            }
            Some(color) => out.push_str(&format!("{tag} style=\"fill: {color}\"")),
            None => out.push_str(tag),
        }
        out.push_str(after);
    }
    out
}

/// Whether `tag` has the class `name`, or one that starts with it when it ends
/// in `-`.
fn class<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    attribute(tag, "class")?
        .split(' ')
        .find(|class| *class == name || name.ends_with('-') && class.starts_with(name))
}

/// `svg`, a pie, with the share on each slice in a color that reads there. The
/// slices come first, the largest first, and then the shares, with none for
/// the smallest slices.
fn slices(svg: &str, ink: &Ink) -> String {
    let mut slices = Vec::new();
    let mut shares = 0;
    fill_texts(svg, |tag| {
        if class(tag, "pieCircle").is_some() {
            slices.push(attribute(tag, "fill").and_then(color));
        }
        class(tag, "slice")?;
        shares += 1;
        let slice = slices.get(shares - 1)?.as_ref()?;
        Some(ink.on(&blend(ink.background(), slice, SLICE)))
    })
}

/// `svg`, a journey, with the name on each section and task in a color that
/// reads there.
fn tasks(svg: &str, ink: &Ink) -> String {
    let fills: HashMap<String, Color> = fills(svg).into_iter().collect();
    let mut cell = None;
    fill_texts(svg, |tag| {
        if let Some(name) = class(tag, "section-type-").or_else(|| class(tag, "task-type-")) {
            cell = fills.get(&format!(".{name}"));
        }
        class(tag, "label")?;
        cell.map(|cell| ink.on(cell))
    })
}

/// What was drawn so far and shows a color: the left, top, right and bottom of
/// each, with the color.
#[derive(Default)]
struct Drawn(Vec<([f64; 4], Color)>);

impl Drawn {
    /// The color on top at the point where `tag` starts, if any is there.
    fn under(&self, tag: &str) -> Option<&Color> {
        let (x, y) = (number(tag, "x")?, number(tag, "y")?);
        let holds =
            |[left, top, right, bottom]: [f64; 4]| x >= left && x < right && y >= top && y < bottom;
        self.0
            .iter()
            .rev()
            .find(|(area, _)| holds(*area))
            .map(|(_, color)| color)
    }

    /// Takes in the rectangle `tag`, as much of which shows as it says, over
    /// what is under it, or else `background`.
    fn add(&mut self, tag: &str, background: &Color) -> Option<()> {
        let fill = attribute(tag, "fill").and_then(color)?;
        let opacity = number(tag, "fill-opacity").unwrap_or(1.);
        let shown = blend(self.under(tag).unwrap_or(background), &fill, opacity);
        let (x, y) = (number(tag, "x")?, number(tag, "y")?);
        let (width, height) = (number(tag, "width")?, number(tag, "height")?);
        self.0.push(([x, y, x + width, y + height], shown));
        Some(())
    }
}

/// `svg`, a treemap, with the text of each part in a color that reads there.
/// The parts are see-through, and lie over the one they are in.
fn parts(svg: &str, ink: &Ink) -> String {
    let mut drawn = Drawn::default();
    fill_texts(svg, |tag| {
        class(tag, "section-")?;
        if tag.starts_with("rect ") {
            drawn.add(tag, ink.background());
        }
        drawn.under(tag).map(|part| ink.on(part))
    })
}

/// `svg`, a sequence diagram, with what is said in a stretch that its source
/// gives a color, with `rect`, in a color that reads there.
fn stretches(svg: &str, ink: &Ink) -> String {
    let mut drawn = Drawn::default();
    fill_texts(svg, |tag| {
        if tag.starts_with("rect ") && attribute(tag, "class").is_none() {
            drawn.add(tag, ink.background());
        }
        ["message-label", "loopText"]
            .iter()
            .find_map(|name| class(tag, name))?;
        drawn.under(tag).map(|stretch| ink.on(stretch))
    })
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

/// `svg`, a C4 diagram, with the text of each person and system in a color
/// that reads on it, where the renderer's white does not.
fn elements(svg: &str, ink: &Ink) -> String {
    let mut element = None;
    fill_texts(svg, |tag| {
        let name = class(tag, "c4-")?;
        if !tag.starts_with("text ") {
            // Its outline, drawn over it, has no fill.
            element = attribute(tag, "fill").and_then(color).or(element.take());
        }
        matches!(
            name,
            "c4-type" | "c4-label" | "c4-technology" | "c4-description"
        )
        .then_some(())?;
        let element = element.as_ref()?;
        let own = attribute(tag, "fill").and_then(color)?;
        (contrast(&own, element) < READABLE).then(|| ink.on(element))
    })
}

#[cfg(test)]
mod tests {
    use super::super::render;
    use super::*;

    fn palette() -> Palette {
        let color = |value: &str| value.to_owned();
        Palette {
            dark: true,
            text: color("#f0f0f1"),
            line: color("#a0a0a1"),
            background: color("#080809"),
            fill: color("#101011"),
            border: color("#202021"),
            group: color("#040405"),
        }
    }

    fn drawn(source: &str) -> String {
        render(source, &palette()).unwrap_or_else(|| panic!("{source} draws"))
    }

    // Every class was lavender with gray lines, whatever the theme.
    #[test]
    fn a_class_has_the_colors_of_a_flowcharts_box() {
        let svg = drawn("classDiagram\n  class Order {\n    +String name\n  }\n  Order --> Pay");
        for rule in [
            ".class-box-bg { fill: #101011; }",
            ".class-box, .class-divider { stroke: #202021; }",
            "{ stroke: #a0a0a1; }",
        ] {
            let at = svg
                .find(rule)
                .unwrap_or_else(|| panic!("{rule} is in {svg}"));
            assert!(svg[at..].contains("</style>"));
            // The last rule wins, so none of the renderer's comes after it.
            assert!(!svg[at..].contains("ECECFF;"));
        }
    }

    #[test]
    fn a_chart_keeps_its_colors_and_its_text_reads_on_them() {
        let source = "pie\n  \"a\" : 50\n  \"b\" : 49\n  \"c\" : 1";
        let svg = drawn(source);
        let slices: Vec<&str> = svg
            .split('<')
            .filter(|tag| class(tag, "pieCircle").is_some())
            .filter_map(|tag| attribute(tag, "fill"))
            .collect();
        assert_eq!(slices.len(), 3);
        assert_eq!(slices[..2], ["#1f2020", "#8a8a8a"]);
        // The smallest slice says nothing.
        assert_eq!(svg.matches("class=\"slice\"").count(), 2);
        assert_eq!(svg.matches("style=\"fill: #f0f0f1; text-anchor").count(), 2);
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
    fn text_gets_the_color_further_from_what_it_is_on() {
        let palette = palette();
        let ink = Ink::of(&palette);
        let on = |value: &str| color(value).map(|cell| ink.on(&cell));
        assert_eq!(on("hsl(60, 100%, 73%)"), Some("#080809"));
        assert_eq!(on("hsl(240, 100%, 46%)"), Some("#f0f0f1"));
        assert_eq!(on("white"), Some("#080809"));
        assert_eq!(on("none"), None);
        // A little of a light color over the dark background stays dark.
        let faint = blend(ink.background(), &Color::rgb(255, 255, 255), 0.2);
        assert_eq!(ink.on(&faint), "#f0f0f1");
    }

    #[test]
    fn what_a_text_says_is_left_alone() {
        let svg = fill_texts("<g><text x=\"1\">a &gt; b</text><rect/></g>", |_| {
            Some("red")
        });
        assert_eq!(
            svg,
            "<g><text x=\"1\" style=\"fill: red\">a &gt; b</text><rect/></g>"
        );
    }
}
