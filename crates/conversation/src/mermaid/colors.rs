//! The colors the renderer gives a diagram whatever the theme: a class is
//! lavender, and text is black in the dark theme too.
//!
//! Boxes, lines and the text on them get the palette, as a flowchart's. Where
//! a color tells parts from each other, as a pie's slices or a board's
//! columns, or is what the source of the diagram asks for, it stays, and the
//! text on it gets the one of the palette's text and background that reads
//! better there.

use std::collections::HashMap;

use selkie::diagrams::DiagramType;
use selkie::render::svg::Color;

use super::Palette;
use super::style::{attribute, class, map_tags, number, sheet, with_css};

/// How much of its color a pie's slice shows: as much as the renderer has it
/// show, but all of it on a dark background, which would turn it gray and
/// unlike the color in the legend.
pub(super) fn slice_opacity(dark: bool) -> f64 {
    if dark { 1. } else { 0.7 }
}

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
        DiagramType::Sequence => stretches(&svg, &ink),
        DiagramType::Pie => slices(&svg, slice_opacity(palette.dark), &ink),
        DiagramType::Journey => tasks(&svg, &ink),
        DiagramType::Treemap => parts(&svg, &ink),
        DiagramType::C4 => elements(&svg, &ink),
        // These win over the rules added here, which have their order.
        DiagramType::Gantt => match sheet(&svg) {
            Some(sheet) => svg.replacen(sheet, &sheet.replace(" !important", ""), 1),
            None => svg,
        },
        DiagramType::Sankey if palette.dark => bands(&svg),
        DiagramType::Flowchart | DiagramType::Block => nodes(&svg, &ink),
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

/// `value` as a color: what the renderer writes, and what the source of a
/// diagram can say.
fn color(value: &str) -> Option<Color> {
    let value = value.trim_end_matches("!important").trim();
    let Some(hsl) = value.strip_prefix("hsl(") else {
        return Color::parse(value).or_else(|| named(value));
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

/// The colors with a name in CSS. The renderer knows a few of them.
const NAMED: &str = "\
    aliceblue:f0f8ff antiquewhite:faebd7 aqua:00ffff aquamarine:7fffd4 \
    azure:f0ffff beige:f5f5dc bisque:ffe4c4 black:000000 blanchedalmond:ffebcd \
    blue:0000ff blueviolet:8a2be2 brown:a52a2a burlywood:deb887 \
    cadetblue:5f9ea0 chartreuse:7fff00 chocolate:d2691e coral:ff7f50 \
    cornflowerblue:6495ed cornsilk:fff8dc crimson:dc143c cyan:00ffff \
    darkblue:00008b darkcyan:008b8b darkgoldenrod:b8860b darkgray:a9a9a9 \
    darkgreen:006400 darkgrey:a9a9a9 darkkhaki:bdb76b darkmagenta:8b008b \
    darkolivegreen:556b2f darkorange:ff8c00 darkorchid:9932cc darkred:8b0000 \
    darksalmon:e9967a darkseagreen:8fbc8f darkslateblue:483d8b \
    darkslategray:2f4f4f darkslategrey:2f4f4f darkturquoise:00ced1 \
    darkviolet:9400d3 deeppink:ff1493 deepskyblue:00bfff dimgray:696969 \
    dimgrey:696969 dodgerblue:1e90ff firebrick:b22222 floralwhite:fffaf0 \
    forestgreen:228b22 fuchsia:ff00ff gainsboro:dcdcdc ghostwhite:f8f8ff \
    gold:ffd700 goldenrod:daa520 gray:808080 green:008000 greenyellow:adff2f \
    grey:808080 honeydew:f0fff0 hotpink:ff69b4 indianred:cd5c5c indigo:4b0082 \
    ivory:fffff0 khaki:f0e68c lavender:e6e6fa lavenderblush:fff0f5 \
    lawngreen:7cfc00 lemonchiffon:fffacd lightblue:add8e6 lightcoral:f08080 \
    lightcyan:e0ffff lightgoldenrodyellow:fafad2 lightgray:d3d3d3 \
    lightgreen:90ee90 lightgrey:d3d3d3 lightpink:ffb6c1 lightsalmon:ffa07a \
    lightseagreen:20b2aa lightskyblue:87cefa lightslategray:778899 \
    lightslategrey:778899 lightsteelblue:b0c4de lightyellow:ffffe0 lime:00ff00 \
    limegreen:32cd32 linen:faf0e6 magenta:ff00ff maroon:800000 \
    mediumaquamarine:66cdaa mediumblue:0000cd mediumorchid:ba55d3 \
    mediumpurple:9370db mediumseagreen:3cb371 mediumslateblue:7b68ee \
    mediumspringgreen:00fa9a mediumturquoise:48d1cc mediumvioletred:c71585 \
    midnightblue:191970 mintcream:f5fffa mistyrose:ffe4e1 moccasin:ffe4b5 \
    navajowhite:ffdead navy:000080 oldlace:fdf5e6 olive:808000 \
    olivedrab:6b8e23 orange:ffa500 orangered:ff4500 orchid:da70d6 \
    palegoldenrod:eee8aa palegreen:98fb98 paleturquoise:afeeee \
    palevioletred:db7093 papayawhip:ffefd5 peachpuff:ffdab9 peru:cd853f \
    pink:ffc0cb plum:dda0dd powderblue:b0e0e6 purple:800080 red:ff0000 \
    rosybrown:bc8f8f royalblue:4169e1 saddlebrown:8b4513 salmon:fa8072 \
    sandybrown:f4a460 seagreen:2e8b57 seashell:fff5ee sienna:a0522d \
    silver:c0c0c0 skyblue:87ceeb slateblue:6a5acd slategray:708090 \
    slategrey:708090 snow:fffafa springgreen:00ff7f steelblue:4682b4 \
    tan:d2b48c teal:008080 thistle:d8bfd8 tomato:ff6347 transparent:000000 \
    turquoise:40e0d0 violet:ee82ee wheat:f5deb3 white:ffffff whitesmoke:f5f5f5 \
    yellow:ffff00 yellowgreen:9acd32";

fn named(name: &str) -> Option<Color> {
    let name = name.to_ascii_lowercase();
    let (_, hex) = NAMED
        .split(' ')
        .filter_map(|color| color.split_once(':'))
        .find(|(known, _)| *known == name)?;
    Color::parse(&format!("#{hex}"))
}

/// The value of the property `name` that `declarations`, as in a rule or a
/// `style`, set last.
fn last<'d>(declarations: &'d str, name: &str) -> Option<&'d str> {
    let (_, value) = declarations
        .split(';')
        .filter_map(|declaration| declaration.split_once(':'))
        .rfind(|(property, _)| property.trim() == name)?;
    Some(value)
}

/// The fill that `declarations` set.
fn declared(declarations: &str) -> Option<Color> {
    last(declarations, "fill").and_then(color)
}

/// The fill `tag` has of its own. What the source of the diagram asked for is
/// in its `style`, and wins.
fn own_fill(tag: &str) -> Option<Color> {
    attribute(tag, "style")
        .and_then(declared)
        .or_else(|| attribute(tag, "fill").and_then(color))
}

/// The fill each selector of `svg`'s style sheet sets, in its order.
fn fills(svg: &str) -> Vec<(String, Color)> {
    let mut fills = Vec::new();
    for rule in sheet(svg).unwrap_or_default().split('}') {
        let Some((selectors, declarations)) = rule.split_once('{') else {
            continue;
        };
        if let Some(fill) = declared(declarations) {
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
    map_tags(svg, |tag| {
        let color = fill(tag).filter(|_| tag.starts_with("text "))?;
        let Some(style) = attribute(tag, "style") else {
            return Some(format!("{tag} style=\"fill: {color}\""));
        };
        // The last fill in it wins.
        let own = format!(" style=\"{style}\"");
        Some(tag.replacen(&own, &format!(" style=\"{style}; fill: {color}\""), 1))
    })
}

/// `svg`, a pie, with the share on each slice in a color that reads there. The
/// slices come first, the largest first, and then the shares, with none for
/// the smallest slices.
fn slices(svg: &str, opacity: f64, ink: &Ink) -> String {
    let mut slices = Vec::new();
    let mut shares = 0;
    fill_texts(svg, |tag| {
        if class(tag, "pieCircle").is_some() {
            slices.push(attribute(tag, "fill").and_then(color));
        }
        class(tag, "slice")?;
        shares += 1;
        let slice = slices.get(shares - 1)?.as_ref()?;
        Some(ink.on(&blend(ink.background(), slice, opacity)))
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
        let fill = own_fill(tag)?;
        let opacity = number(tag, "fill-opacity").unwrap_or(1.);
        let shown = blend(self.under(tag).unwrap_or(background), &fill, opacity);
        let (x, y) = (number(tag, "x")?, number(tag, "y")?);
        let (width, height) = (number(tag, "width")?, number(tag, "height")?);
        self.0.push(([x, y, x + width, y + height], shown));
        Some(())
    }
}

/// `svg`, a treemap, with the text of each part in a color that reads there.
/// The parts are see-through, and lie over the one they are in. A color that
/// the source gives the text stays.
fn parts(svg: &str, ink: &Ink) -> String {
    let mut drawn = Drawn::default();
    fill_texts(svg, |tag| {
        class(tag, "section-")?;
        if tag.starts_with("rect ") {
            drawn.add(tag, ink.background());
        }
        let chosen = attribute(tag, "style").and_then(declared).is_some();
        drawn
            .under(tag)
            .filter(|_| !chosen)
            .map(|part| ink.on(part))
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

/// `svg`, a Sankey diagram, with bands that show on a dark background. The
/// renderer multiplies them with what they are on, which leaves dark dark.
/// Screened, they are light there, and the labels under them stay lighter.
fn bands(svg: &str) -> String {
    map_tags(svg, |tag| {
        class(tag, "link")?;
        Some(tag.replace("mix-blend-mode: multiply", "mix-blend-mode: screen"))
    })
}

/// `svg`, a flowchart or a block diagram, with the text on each node that its
/// source gives a fill, but no color for the text, in a color that reads there.
/// The renderer has white on orange.
fn nodes(svg: &str, ink: &Ink) -> String {
    let fills: HashMap<String, Color> = fills(svg).into_iter().collect();
    let mut node = None;
    let mut chosen = false;
    fill_texts(svg, |tag| {
        if class(tag, "node").is_some() {
            chosen = false;
            node = attribute(tag, "class")?
                .split(' ')
                .find_map(|class| fills.get(&format!(".{class} .node-bkg")))
                .cloned();
        } else if !tag.starts_with("text ") {
            let style = attribute(tag, "style")?;
            chosen |= last(style, "color").is_some();
            node = declared(style).or(node.take());
        }
        class(tag, "label").or_else(|| class(tag, "block-label"))?;
        let node = node.as_ref().filter(|_| !chosen)?;
        // It can be see-through.
        Some(ink.on(&blend(ink.background(), node, 1.)))
    })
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
        // As in the light theme, where the dark one has them black.
        assert_eq!(slices[..2], ["#ececff", "#ffffde"]);
        // The smallest slice says nothing.
        assert_eq!(svg.matches("class=\"slice\"").count(), 2);
        assert_eq!(svg.matches("; fill: #080809\"").count(), 2);
    }

    // `!important` was taken out of the names of the tasks too.
    #[test]
    fn a_gantt_chart_says_what_its_source_says() {
        let svg = drawn(
            "gantt\n  title Now !important\n  dateFormat YYYY-MM-DD\n  \
             section Ship !important\n  It is !important :a, 2026-01-01, 9d",
        );
        assert!(!sheet(&svg).expect("a style sheet").contains("!important"));
        for text in ["Now", "Ship", "It is"] {
            assert!(svg.contains(&format!("{text} !important")), "{text}");
        }
    }

    #[test]
    fn a_fill_from_the_source_stays_and_its_text_reads_on_it() {
        let (on_light, on_dark) = ("fill: #080809", "fill: #f0f0f1");
        for (source, fill, text, says) in [
            (
                "flowchart\n  A[a]\n  style A fill:orange",
                "fill:orange",
                on_light,
                "a",
            ),
            (
                "flowchart\n  A[a]\n  style A fill:midnightblue",
                "fill:midnightblue",
                on_dark,
                "a",
            ),
            (
                "block-beta\n  A[\"a\"]\n  style A fill:#ffee01",
                "fill:#ffee01",
                on_light,
                "a",
            ),
            (
                "block-beta\n  A[\"a\"]\n  classDef hot fill:lightblue\n  class A hot",
                "fill:lightblue",
                on_light,
                "a",
            ),
            (
                "treemap-beta\n\"s\"\n  \"a\": 1:::hot\nclassDef hot fill:#000000;",
                "fill:#000000",
                on_dark,
                "a",
            ),
            // Little of the white shows.
            (
                "flowchart\n  A[a]\n  style A fill:#ffffff11",
                "fill:#ffffff11",
                on_dark,
                "a",
            ),
            // The color its source gives the text wins.
            (
                "flowchart\n  A[a]\n  style A fill:orange,color:navy",
                "fill:orange",
                "fill: navy",
                "a",
            ),
        ] {
            let svg = drawn(source);
            assert!(svg.contains(fill), "{source}");
            let (before, _) = svg.split_once(&format!(">{says}</text>")).expect(source);
            let tag = before.rsplit('<').next().unwrap_or_default();
            assert!(tag.contains(text), "{source}: {tag}");
        }
        // Without a fill of its own, a node after one has the palette's.
        let svg = drawn("flowchart\n  A[a] --> B[b]\n  style A fill:orange");
        let (before, _) = svg.split_once(">b</text>").expect("the text of B");
        assert!(
            !before
                .rsplit('<')
                .next()
                .unwrap_or_default()
                .contains("fill")
        );
    }

    #[test]
    fn the_bands_of_a_sankey_diagram_show_in_the_dark() {
        let source = "sankey-beta\nmix-blend-mode: multiply,b,1";
        let dark = drawn(source);
        assert!(dark.contains("style=\"mix-blend-mode: screen\""));
        assert!(!dark.contains("style=\"mix-blend-mode: multiply\""));
        assert!(dark.contains(">mix-blend-mode: multiply\n"));
        let mut light = palette();
        light.dark = false;
        let light = render(source, &light).expect("it draws");
        assert!(light.contains("style=\"mix-blend-mode: multiply\""));
    }

    #[test]
    fn text_gets_the_color_further_from_what_it_is_on() {
        let palette = palette();
        let ink = Ink::of(&palette);
        let on = |value: &str| color(value).map(|cell| ink.on(&cell));
        assert_eq!(on("hsl(60, 100%, 73%)"), Some("#080809"));
        assert_eq!(on("hsl(240, 100%, 46%)"), Some("#f0f0f1"));
        assert_eq!(on("white"), Some("#080809"));
        assert_eq!(on("LightYellow"), Some("#080809"));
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
