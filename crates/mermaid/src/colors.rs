//! The colors the renderer gives a diagram whatever the theme: a class is
//! lavender, text is black in the dark theme too, and a chart is as colorful
//! as it can be.
//!
//! Boxes, lines and text get the palette, as a flowchart's. Where a color tells
//! parts from each other, as a pie's slices or a timeline's sections, each part
//! has a wash of one of the palette's colors for that, with an edge of more of
//! it. A fill that the source of the diagram asks for stays, and the text on it
//! gets the one of the palette's text and background that reads better there.

use std::collections::HashMap;

use selkie::diagrams::DiagramType;
use selkie::render::Theme;
use selkie::render::svg::Color;

use super::Palette;
use super::style::{attribute, class, map_tags, number, sheet, with_css, with_number};

/// How much of its color a part of a chart shows, and its edge.
const WASH: f64 = 0.18;
const EDGE: f64 = 0.6;

/// How much a pie's slice shows, which has no edge, and how much one past the
/// sixth, where the colors start again.
const SLICE: f64 = 0.45;
const NEXT_SLICE: f64 = 0.22;

/// The least contrast of text that is easy to read, from WCAG 2.
const READABLE: f64 = 4.5;

/// The outlines the renderer gives C4's external elements, which is all that
/// tells them from the others.
const EXTERNAL: [&str; 3] = ["#4e5b63", "#8a8a8a", "#a6a6a6"];

/// Gives `theme` the colors of charts that the renderer has a setting for.
pub(super) fn charts(theme: &mut Theme, palette: &Palette) {
    let ink = Ink::of(palette);
    let Palette {
        text,
        line,
        background,
        fill,
        border,
        parts,
        info,
        ..
    } = palette;
    let slices = |share: f64| parts.iter().map(move |part| (part, share));
    theme.pie_colors = slices(SLICE)
        .chain(slices(NEXT_SLICE))
        .map(|(part, share)| ink.wash(part, share))
        .collect();
    theme.pie_opacity = "1".to_owned();
    theme.sankey_node_colors = parts.to_vec();
    theme.sankey_link_opacity = "0.3".to_owned();
    theme.journey_actor_colors = parts.to_vec();
    theme.journey_face_color.clone_from(fill);
    theme.journey_text_color.clone_from(text);
    theme.xychart_plot_color_palette = parts.to_vec();
    theme.xychart_background_color.clone_from(background);
    theme.quadrant_point_fill.clone_from(info);
    for color in [&mut theme.quadrant1_fill, &mut theme.quadrant3_fill] {
        color.clone_from(fill);
    }
    for color in [&mut theme.quadrant2_fill, &mut theme.quadrant4_fill] {
        color.clone_from(background);
    }
    for color in [
        &mut theme.quadrant_internal_border_stroke,
        &mut theme.quadrant_external_border_stroke,
    ] {
        color.clone_from(border);
    }
    for color in [
        &mut theme.xychart_x_axis_line_color,
        &mut theme.xychart_x_axis_tick_color,
        &mut theme.xychart_y_axis_line_color,
        &mut theme.xychart_y_axis_tick_color,
    ] {
        color.clone_from(line);
    }
    for color in [
        &mut theme.xychart_title_color,
        &mut theme.xychart_x_axis_title_color,
        &mut theme.xychart_x_axis_label_color,
        &mut theme.xychart_y_axis_title_color,
        &mut theme.xychart_y_axis_label_color,
        &mut theme.quadrant_title_fill,
        &mut theme.quadrant_text_fill,
        &mut theme.quadrant1_text_fill,
        &mut theme.quadrant2_text_fill,
        &mut theme.quadrant3_text_fill,
        &mut theme.quadrant4_text_fill,
        &mut theme.quadrant_point_text_fill,
        &mut theme.quadrant_x_axis_text_fill,
        &mut theme.quadrant_y_axis_text_fill,
        &mut theme.task_text_light_color,
        &mut theme.task_text_dark_color,
    ] {
        color.clone_from(text);
    }
}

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
        parts,
        info,
        danger,
        warning,
        ..
    } = palette;
    // The part that a section, a branch or a curve with the number `at` is.
    let part = |at: usize| &parts[at % parts.len()];
    let look = |color: &str| {
        let (wash, edge) = (ink.wash(color, WASH), ink.edge(color));
        format!("fill: {wash}; stroke: {edge};")
    };
    let svg = match kind {
        DiagramType::Sequence => stretches(&svg, &ink),
        DiagramType::Treemap => cells(&svg, &ink, parts),
        // These win over the rules added here, which have their order.
        DiagramType::Gantt => match sheet(&svg) {
            Some(sheet) => svg.replacen(sheet, &sheet.replace(" !important", ""), 1),
            None => svg,
        },
        DiagramType::Sankey => bands(&svg, palette.dark),
        DiagramType::Architecture => icons(&svg, &ink, palette),
        DiagramType::Flowchart | DiagramType::Block => nodes(&svg, &ink),
        _ => svg,
    };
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
        DiagramType::Pie => {
            format!(".pieTitleText, .legend text, .slice {{ fill: {text}; }}")
        }
        DiagramType::Journey => {
            let mut css = format!(
                ".label {{ fill: {text}; }} \
                 .activity-line, .task-line, .mouth {{ stroke: {line}; }} \
                 #arrowhead path {{ fill: {line}; }} \
                 .face-group circle {{ fill: {line}; stroke: {line}; }} \
                 .face-group .face {{ fill: {fill}; }} "
            );
            for at in 0..8 {
                css += &format!(
                    ".section-type-{at}, .task-type-{at} {{ {} }} \
                     .actor-{at} {{ stroke: {background}; }} ",
                    look(part(at))
                );
            }
            css
        }
        // The first section has the number -1.
        DiagramType::Timeline => (0..13)
            .map(|at| {
                let section = at as i32 - 1;
                format!(
                    ".node-section-{section} {{ {} }} \
                     .node-line-{section} {{ stroke: {}; }} \
                     .section-{section} text {{ fill: {text}; }} ",
                    look(part(at)),
                    ink.edge(part(at))
                )
            })
            .collect(),
        DiagramType::Mindmap => {
            let mut css = String::new();
            for at in 0..11 {
                let edge = ink.edge(part(at));
                css += &format!(
                    ".section-{at} .node-bkg {{ {} }} \
                     .section-edge-{at}, .node-line-{at} {{ stroke: {edge}; }} \
                     .section-{at} text {{ fill: {text}; }} ",
                    look(part(at))
                );
            }
            css + &format!(
                ".section-root .node-bkg {{ fill: {fill}; stroke: {border}; }} \
                 .section-root text {{ fill: {text}; }} .edge {{ stroke-width: 2px; }}"
            )
        }
        // The names have an outline from the group they are in.
        DiagramType::Kanban => format!(
            ".sections rect {{ fill: {group}; stroke: {border}; }} \
             .items rect {{ fill: {fill}; stroke: {border}; }} \
             .section-label, .kanban-label, .kanban-ticket, .kanban-assigned \
             {{ fill: {text}; stroke: none; }} \
             .priority-indicator {{ stroke: {border}; }} \
             .priority-indicator[stroke=\"red\"] {{ stroke: {danger}; }} \
             .priority-indicator[stroke=\"orange\"] {{ stroke: {warning}; }} \
             .priority-indicator[stroke=\"blue\"] {{ stroke: {info}; }}"
        ),
        DiagramType::Gantt => {
            let mut css = format!(
                ".section {{ fill: none; }} .section0, .section2 {{ fill: {line}; opacity: 0.06; }} \
                 .grid .tick line {{ stroke: {border}; }} \
                 .today {{ stroke: {danger}; }} .vert {{ stroke: {line}; }} \
                 .vertText, .taskTextOutsideRight, .taskTextOutsideLeft {{ fill: {text}; }} "
            );
            let done = ink.wash(line, 0.16);
            let (active, crit) = (look(info), look(danger));
            let critical = ink.edge(danger);
            for at in 0..4 {
                css += &format!(
                    ".task{at} {{ fill: {fill}; stroke: {border}; }} \
                     .done{at} {{ fill: {done}; stroke: {done}; }} \
                     .active{at} {{ {active} }} .crit{at} {{ {crit} }} \
                     .activeCrit{at} {{ {active} stroke: {critical}; }} \
                     .doneCrit{at} {{ fill: {done}; stroke: {critical}; }} \
                     .task{at}, .done{at}, .active{at}, .crit{at}, .activeCrit{at}, \
                     .doneCrit{at} {{ stroke-width: 1px; }} "
                );
            }
            css
        }
        DiagramType::C4 => {
            let shapes = [".c4-element", ".c4-db", ".c4-queue"];
            let outlines = [".c4-db-top", ".c4-queue-right"];
            let edge = ink.edge(info);
            let external = |classes: &[&str]| -> String {
                let selector =
                    |class: &&str| EXTERNAL.map(|stroke| format!("{class}[stroke=\"{stroke}\"]"));
                let selectors: Vec<String> = classes.iter().flat_map(selector).collect();
                selectors.join(", ")
            };
            format!(
                "{} {{ {} }} {} {{ stroke: {edge}; }} \
                 {} {{ fill: {group}; stroke: {border}; }} {} {{ stroke: {border}; }} \
                 .c4-element-group text, .c4-title, .c4-boundary-label, .c4-boundary-type, \
                 .c4-rel-label, .c4-rel-technology {{ fill: {text}; }} \
                 .c4-relationship, .c4-boundary {{ stroke: {line}; }} \
                 #c4-arrow path, #c4-arrow-reverse path {{ fill: {line}; }}",
                shapes.join(", "),
                look(info),
                outlines.join(", "),
                external(&shapes),
                external(&outlines),
            )
        }
        // The rings lie over each other.
        DiagramType::Radar => {
            let mut css = format!(
                ".radarGraticule {{ fill: {line}; fill-opacity: 0.03; stroke: {border}; }} \
                 .radarAxisLine {{ stroke: {border}; stroke-width: 1px; }} "
            );
            for at in 0..8 {
                let color = part(at);
                css += &format!(
                    ".radarCurve-{at}, .radarLegendBox-{at} \
                     {{ fill: {color}; stroke: {color}; fill-opacity: {WASH}; }} "
                );
            }
            css
        }
        DiagramType::XyChart => {
            format!(".xychart-bar {{ fill-opacity: {WASH}; stroke-width: 1px; }}")
        }
        _ => return svg,
    };
    with_css(svg, &css)
}

/// The palette's colors for text, and what text is on.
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

    /// `share` of `color` on the background, or as much of it as the text can
    /// still be read on.
    fn wash(&self, color: &str, mut share: f64) -> String {
        let text = &self.colors[0].1;
        loop {
            let washed = self.mix(color, share);
            if share <= 0. || contrast(text, &washed) >= READABLE {
                return hex(&washed);
            }
            share -= 0.01;
        }
    }

    /// The edge of what is washed with `color`.
    fn edge(&self, color: &str) -> String {
        hex(&self.mix(color, EDGE))
    }

    fn mix(&self, color: &str, share: f64) -> Color {
        let background = self.background();
        let color = Color::parse(color).unwrap_or_else(|| background.clone());
        blend(background, &color, share.max(0.))
    }
}

fn hex(color: &Color) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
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
        filled(tag, color)
    })
}

/// `tag` filled with `color`.
fn filled(tag: &str, color: &str) -> Option<String> {
    let Some(style) = attribute(tag, "style") else {
        return Some(format!("{tag} style=\"fill: {color}\""));
    };
    // The last fill in it wins.
    let own = format!(" style=\"{style}\"");
    Some(tag.replacen(&own, &format!(" style=\"{style}; fill: {color}\""), 1))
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

/// `svg`, a treemap, with each part in a wash of the color of its section, one
/// of `parts`, and with an edge, and its text in a color that reads there. What
/// the source gives a part or its text stays.
fn cells(svg: &str, ink: &Ink, parts: &[String]) -> String {
    let mut drawn = Drawn::default();
    map_tags(svg, |tag| {
        let section = class(tag, "section-")?;
        if !tag.starts_with("rect ") {
            let chosen = attribute(tag, "style").and_then(declared).is_some();
            let color = ink.on(drawn.under(tag).filter(|_| !chosen)?);
            return filled(tag, color);
        }
        let own = attribute(tag, "style").unwrap_or_default();
        let at: usize = section.trim_start_matches("section-").parse().ok()?;
        let color = &parts[at % parts.len()];
        // A leaf lies on the section it is in.
        let leaf = class(tag, "treemapLeaf").is_some();
        let wash = ink.wash(color, if leaf { WASH } else { WASH / 2. });
        let edge = ink.edge(color);
        let look = format!("fill: {wash}; stroke: {edge}; stroke-width: 1px; {own}");
        let mut cell = tag.replacen(&format!(" style=\"{own}\""), "", 1);
        if declared(own).is_none() {
            cell = with_number(&cell, "fill-opacity", 1.);
            cell = with_number(&cell, "stroke-opacity", 1.);
        }
        let end = if cell.ends_with('/') { "/" } else { "" };
        let cell = format!("{} style=\"{look}\"{end}", cell.trim_end_matches('/'));
        drawn.add(&cell, ink.background());
        Some(cell)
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

/// `svg`, a Sankey diagram, with each bar in its color, which the renderer's
/// style sheet has it lose, and with bands that show on a `dark` background.
/// The renderer multiplies them with what they are on, which leaves dark dark.
/// Screened, they are light there, and the labels under them stay lighter.
fn bands(svg: &str, dark: bool) -> String {
    let mut bar = false;
    map_tags(svg, |tag| {
        if tag.starts_with("g ") {
            bar = class(tag, "node").is_some();
        }
        if dark && class(tag, "link").is_some() {
            return Some(tag.replace("mix-blend-mode: multiply", "mix-blend-mode: screen"));
        }
        let color = attribute(tag, "fill").filter(|_| bar && tag.starts_with("rect "))?;
        let style = format!("rect style=\"fill: {color}; stroke: none\" ");
        Some(tag.replacen("rect ", &style, 1))
    })
}

/// `svg`, an architecture diagram, with its icons as the other boxes, drawn in
/// the color of text. Their colors are in the icons themselves.
fn icons(svg: &str, ink: &Ink, palette: &Palette) -> String {
    let (wash, edge) = (ink.wash(&palette.info, WASH), ink.edge(&palette.info));
    let behind = format!("fill: {wash}; stroke: {edge}; stroke-width: 2px;");
    map_tags(svg, |tag| {
        let style = attribute(tag, "style").filter(|style| !style.is_empty())?;
        let own = style
            .replace("fill: #087ebf; stroke-width: 0px;", &behind)
            .replace("#fff", &palette.text);
        Some(tag.replacen(style, &own, 1))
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::{render, tests::palette};
    use super::*;

    fn drawn(source: &str) -> String {
        render(source, &palette(true)).unwrap_or_else(|| panic!("{source} draws"))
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

    // The renderer has a slice show less of its color than its square does.
    #[test]
    fn the_legend_of_a_pie_has_the_colors_of_its_slices() {
        let parts: String = (0..8)
            .map(|at| format!("  \"p{at}\" : {}\n", 20 - at))
            .collect();
        let svg = drawn(&format!("pie\n{parts}"));
        let (pie, legend) = svg.split_once("class=\"legend\"").expect("a legend");
        let slices: Vec<String> = pie
            .split('<')
            .filter(|tag| class(tag, "pieCircle").is_some())
            .filter_map(|tag| own_fill(tag).as_ref().map(hex))
            .collect();
        assert_eq!(slices.len(), 8);
        assert_eq!(slices.iter().collect::<HashSet<_>>().len(), 8);
        for slice in &slices {
            let square = square(slice);
            assert!(legend.contains(&square), "{square} is in {legend}");
        }
        assert!(svg.contains("opacity: 1;"));
    }

    /// The fill of a legend's square in `color`, `#rrggbb`, as the renderer
    /// writes it.
    fn square(color: &str) -> String {
        let color = Color::parse(color).expect("a color");
        format!("fill: rgb({}, {}, {})", color.r, color.g, color.b)
    }

    #[test]
    fn a_wash_stops_where_text_can_no_longer_be_read() {
        let palette = palette(true);
        let ink = Ink::of(&palette);
        assert_eq!(ink.wash("#ffffff", 0.), palette.background);
        let little = ink.wash("#ffffff", 0.1);
        assert_eq!(little, "#212122");
        let text = Color::parse(&palette.text).expect("a color");
        let most = Color::parse(&ink.wash("#ffffff", 1.)).expect("a color");
        let read = contrast(&text, &most);
        assert!((READABLE..READABLE + 0.3).contains(&read), "{read}");
    }

    #[test]
    fn a_c4_element_outside_is_not_washed() {
        let svg = drawn("C4Context\n  Person(a, \"A\")\n  System_Ext(b, \"B\")");
        // What the renderer tells them by.
        for stroke in ["#073b6f", EXTERNAL[1]] {
            assert!(svg.contains(&format!("stroke=\"{stroke}\"")), "{stroke}");
        }
        assert!(svg.contains(&format!(".c4-element[stroke=\"{}\"]", EXTERNAL[1])));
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
        let light = render(source, &palette(false)).expect("it draws");
        assert!(light.contains("style=\"mix-blend-mode: multiply\""));
    }

    #[test]
    fn text_gets_the_color_further_from_what_it_is_on() {
        let palette = palette(true);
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
