//! Whether every text in every kind of diagram can be read, its color against
//! what is drawn right behind it, and whether the parts of a chart can be told
//! from each other, in tern's light and dark themes and in one of a user's.

use std::collections::HashMap;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{DevicePixels, SvgRenderer, SvgSize, TestAppContext, size};
use tern_conversation::mermaid::{Palette, render};
use usvg::fontdb::{Database, Family, Query};
use usvg::{Group, Node, Paint};

/// The least contrast of text that is not large, from WCAG 2.
const LEAST: f32 = 4.5;

/// The share of what is behind a text that may have less contrast with it, as
/// a line that passes.
const PASSING: f32 = 0.1;

/// Each kind the renderer draws, with every part of it that has text, and those
/// whose source can say what colors to draw it in.
const KINDS: [(&str, &str); 25] = [
    (
        "flowchart",
        "flowchart LR
  A[Order] -->|yes| B{Check}
  subgraph S[Group]
    B --> C((Done))
  end
  style A fill:#ffe0e0
  classDef deep fill:#113355
  class C deep",
    ),
    (
        "sequence",
        "sequenceDiagram
  autonumber
  actor U as User
  participant S as Server
  U->>+S: order
  Note over U,S: a note
  loop Every day
    S-->>U: state
  end
  alt Paid
    S-->>U: shipped
  else Refused
    S-->>-U: again
  end
  par One
    U->>S: this
  and Two
    U->>S: that
  end
  rect rgb(200, 220, 255)
    U->>S: tinted
  end",
    ),
    (
        "state",
        "stateDiagram-v2
  [*] --> Received
  Received --> Paying : pay
  state Paying {
    [*] --> Waiting
    Waiting --> Approved : approve
  }
  Paying --> [*]
  note left of Paying : a note
  Approved : Approved by the bank",
    ),
    (
        "class",
        "classDiagram
  class Order {
    <<interface>>
    +String name
    +pay() bool
  }
  class Pay~T~
  Order \"1\" --> \"many\" Pay : asks
  note for Order \"a note\"
  namespace Shop {
    class Cart
  }",
    ),
    (
        "er",
        "erDiagram
  CUSTOMER ||--o{ ORDER : places
  ORDER {
    string id PK \"the number\"
    int total
    string note
  }",
    ),
    (
        "git",
        "gitGraph
  commit id: \"start\" tag: \"v1\"
  branch dev
  commit id: \"work\"
  branch side
  commit id: \"more\"
  branch third
  commit id: \"even\"
  checkout main
  commit id: \"big\" type: HIGHLIGHT
  merge dev",
    ),
    (
        "pie",
        "pie showData title Share
  \"Rust\" : 40
  \"Swift\" : 20
  \"C\" : 15
  \"Go\" : 10
  \"Java\" : 8
  \"Perl\" : 7",
    ),
    (
        "gantt",
        "gantt
  title Plan
  dateFormat YYYY-MM-DD
  section Design
  Tidy up :done, a1, 2026-01-01, 9d
  Draw it :active, a2, after a1, 9d
  section Build
  Write it :crit, a3, after a2, 9d
  Test it :a4, after a3, 9d
  Short :a5, after a4, 1d
  section Ship
  Release :milestone, a6, after a5, 0d
  section Rest
  Sleep :a7, after a5, 9d",
    ),
    (
        "journey",
        "journey
  title A day
  section Go
    Coffee: 5: Me
    Train: 1: Me, You
  section Work
    Code: 3: Me
  section Home
    Eat: 4: You",
    ),
    (
        "mindmap",
        "mindmap
  root((Task))
    Design
      Colors
      Lines
    Build
      Code
    Ship
    Rest
    Learn
    Plan",
    ),
    (
        "timeline",
        "timeline
  title History
  section Early
    2024 : Founded : First hire
    2025 : Shipped
  section Late
    2026 : Grew
    2027 : Sold
    2028 : Gone",
    ),
    (
        "quadrant",
        "quadrantChart
  title Ranks
  x-axis Low --> High
  y-axis Few --> Many
  quadrant-1 Do
  quadrant-2 Plan
  quadrant-3 Drop
  quadrant-4 Later
  One: [0.3, 0.6]
  Two: [0.8, 0.2]",
    ),
    (
        "requirement",
        "requirementDiagram
  requirement pay {
    id: 1
    text: it is paid
    risk: high
    verifymethod: test
  }
  element app {
    type: code
    docref: here
  }
  app - satisfies -> pay",
    ),
    (
        "xychart",
        "xychart-beta
  title \"Sales\"
  x-axis \"Month\" [Jan, Feb, Mar]
  y-axis \"Sold\" 0 --> 50
  bar [10, 40, 25]
  line [12, 30, 20]",
    ),
    (
        "kanban",
        "kanban
  todo[To do]
    a[Write]
    b[Read]@{ ticket: T-1, assigned: \"me\", priority: \"High\" }
  doing[Doing]
    c[Test]
  done[Done]
    d[Plan]
  later[Later]
    e[Rest]",
    ),
    (
        "block",
        "block-beta
  columns 2
  a[\"Order\"] b((\"Pay\"))
  c[\"In\"] d[\"Out\"]",
    ),
    (
        "c4",
        "C4Context
  title Parts
  Person(u, \"User\", \"uses it\")
  System(s, \"Shop\", \"sells it\")
  System_Ext(p, \"Bank\", \"pays it\")
  Person_Ext(v, \"Guest\", \"looks at it\")
  SystemDb(d, \"Store\", \"keeps it\")
  Rel(u, s, \"orders\", \"web\")
  Rel(s, p, \"asks\")",
    ),
    (
        "flowchart with fills",
        "flowchart LR
  subgraph g[Team]
    A[orange] --> B[pink]:::hot
  end
  B --> C((blue)) --> D{dark}
  D --> E[own]
  classDef hot fill:pink
  style A fill:orange
  style C fill:lightblue
  style D fill:#112233
  style E fill:#ffee01,color:navy",
    ),
    (
        "block with fills",
        "block-beta
  columns 3
  a[\"yellow\"] b((\"blue\")) c[\"plain\"]
  style a fill:#ffee01
  classDef hot fill:lightblue
  class b hot",
    ),
    (
        "treemap with fills",
        "treemap-beta
\"Sales\":::hot
  \"Home\": 40
  \"Away\": 20:::cold
\"Cost\"
  \"Rent\": 30
classDef hot fill:#ffee01;
classDef cold fill:#000000;",
    ),
    (
        "architecture",
        "architecture-beta
  group g(cloud)[Shop]
  service db(database)[Store] in g
  service s(server)[Server] in g
  db:L -- R:s",
    ),
    (
        "sankey",
        "sankey-beta\nPower,Heat,10\nPower,Light,5\nSun,Power,15",
    ),
    (
        "treemap",
        "treemap-beta
\"Sales\"
  \"Home\": 40
  \"Away\"
    \"East\": 20
    \"West\": 15
\"Costs\"
  \"Rent\": 30",
    ),
    (
        "radar",
        "radar-beta
  title Skills
  axis a[\"Speed\"], b[\"Calm\"], c[\"Ease\"]
  curve x[\"Now\"]{3,4,5}
  curve y[\"Then\"]{5,2,3}",
    ),
    (
        "packet",
        "packet-beta
  title Header
  0-15: \"From\"
  16-31: \"To\"
  32-63: \"Length\"",
    ),
];

type Color = [f32; 3];

/// A text of a diagram: what it says, its color with how much of it shows, and
/// its box.
struct Text {
    says: String,
    color: Color,
    opacity: f32,
    area: usvg::Rect,
}

fn texts(group: &Group, opacity: f32, found: &mut Vec<Text>) {
    let opacity = opacity * group.opacity().get();
    for node in group.children() {
        match node {
            Node::Group(group) => texts(group, opacity, found),
            Node::Text(text) => {
                for chunk in text.chunks() {
                    for span in chunk.spans() {
                        let says = chunk.text()[span.start()..span.end()].trim().to_owned();
                        let Some(fill) = span.fill() else { continue };
                        let Paint::Color(color) = fill.paint() else {
                            continue;
                        };
                        if !says.is_empty() && span.is_visible() {
                            found.push(Text {
                                says,
                                color: [color.red, color.green, color.blue].map(f32::from),
                                opacity: opacity * fill.opacity().get(),
                                area: text.abs_bounding_box(),
                            });
                        }
                    }
                }
            }
            Node::Path(_) | Node::Image(_) => {}
        }
    }
}

/// `svg` with no text in it. Text that is only see-through would not do: a
/// font with colors of its own, as one of emoji, draws digits all the same.
fn without_text(svg: &str) -> String {
    let mut parts = svg.split("<text");
    let mut left = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        left.push_str(part.split_once("</text>").map_or("", |(_, after)| after));
    }
    left
}

fn luminance(color: Color) -> f32 {
    let [r, g, b] = color.map(|value| {
        let value = value / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Each text of the diagram `source` with the least contrast it has with a
/// color behind it.
fn read(
    source: &str,
    palette: &Palette,
    renderer: &SvgRenderer,
    options: &usvg::Options,
) -> Vec<(String, f32, String)> {
    let Some(svg) = render(source, palette) else {
        panic!("{source} draws");
    };
    let tree = match usvg::Tree::from_str(&svg, options) {
        Ok(tree) => tree,
        Err(error) => panic!("{source}: {error}"),
    };
    let mut found = Vec::new();
    texts(tree.root(), 1., &mut found);
    let pixels = size(
        DevicePixels(tree.size().width().round() as i32),
        DevicePixels(tree.size().height().round() as i32),
    );
    let Ok(parsed) = renderer.parse_svg(without_text(&svg).as_bytes()) else {
        panic!("{source} is still an SVG without its text");
    };
    let Ok(drawn) = renderer.render_parsed(&parsed, SvgSize::ExactSize(pixels)) else {
        panic!("{source} draws without its text");
    };
    let across = drawn.size(0).width.0 as usize;
    let Some(bytes) = drawn.as_bytes(0) else {
        panic!("{source} has pixels");
    };
    let bytes = bytes.as_chunks::<4>().0;
    found
        .into_iter()
        .map(|text| {
            let mut behind: HashMap<[u8; 4], usize> = HashMap::new();
            let area = text.area;
            for y in area.top() as usize..area.bottom() as usize {
                for x in area.left() as usize..area.right() as usize {
                    if x < across
                        && let Some(pixel) = bytes.get(y * across + x)
                    {
                        *behind.entry(*pixel).or_default() += 1;
                    }
                }
            }
            let mut behind: Vec<(f32, usize, String)> = behind
                .into_iter()
                .map(|([b, g, r, _], count)| {
                    let under = [r, g, b].map(f32::from);
                    let shows =
                        |i: usize| text.color[i] * text.opacity + under[i] * (1. - text.opacity);
                    let shown = [shows(0), shows(1), shows(2)];
                    let colors = format!("{shown:.0?} on {under:.0?}");
                    (contrast(shown, under), count, colors)
                })
                .collect();
            behind.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut passing = PASSING
                * behind
                    .iter()
                    .map(|(_, count, _)| *count as f32)
                    .sum::<f32>();
            let least = behind.into_iter().find(|(_, count, _)| {
                passing -= *count as f32;
                passing < 0.
            });
            let Some((least, _, colors)) = least else {
                panic!("{} is outside of the drawing of {source}", text.says);
            };
            (text.says, least, colors)
        })
        .collect()
}

/// The palette of the theme `mode`, or of a user's own on top of it, whose
/// colors let through some of what is under them.
fn colors(mode: ThemeMode, own: bool, cx: &mut TestAppContext) -> (Palette, SvgRenderer) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        tern_ui::theme::install(cx);
        Theme::change(mode, None, cx);
        if own {
            let theme = Theme::global_mut(cx);
            theme.input = theme.input.opacity(0.);
            theme.popover = theme.foreground.opacity(0.08);
            theme.muted = theme.foreground.opacity(0.05);
            theme.border = theme.foreground.opacity(0.3);
            theme.info = theme.success.opacity(0.7);
            theme.danger = theme.danger.opacity(0.7);
        }
        (super::palette(cx), cx.svg_renderer())
    })
}

/// The fonts of the computer the test runs on, with one that stands for sans
/// serif, whatever its name, or `None` where there is none with letters.
fn fonts() -> Option<Database> {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    let sans_serif = Query {
        families: &[Family::SansSerif],
        ..Query::default()
    };
    if fonts.query(&sans_serif).is_none() {
        let name = fonts
            .faces()
            .filter_map(|face| Some(face.families.first()?.0.clone()))
            .find(|name| !name.contains("Emoji"))?;
        fonts.set_sans_serif_family(name.as_str());
        fonts.set_serif_family(name);
    }
    Some(fonts)
}

fn assert_readable(mode: ThemeMode, own: bool, cx: &mut TestAppContext) {
    let (palette, renderer) = colors(mode, own, cx);
    // Without a font, nothing says how large a text is. The colors are the same
    // on every system, so one with a font finds what is wrong with them.
    let Some(fonts) = fonts() else { return };
    let mut options = usvg::Options::default();
    *options.fontdb_mut() = fonts;
    let mut faint = Vec::new();
    for (kind, source) in KINDS {
        let texts = read(source, &palette, &renderer, &options);
        assert!(!texts.is_empty(), "{kind} has text");
        for (says, contrast, colors) in texts {
            if contrast < LEAST {
                faint.push(format!("{kind} {says:?}: {contrast:.1}, {colors}"));
            }
        }
    }
    assert!(faint.is_empty(), "{}", faint.join("\n"));
}

// White on lavender in a timeline, and on the page as a sequence's numbers.
#[gpui_kit::test]
fn every_text_can_be_read_in_the_light_theme(cx: &mut TestAppContext) {
    assert_readable(ThemeMode::Light, false, cx);
}

// Black or dark gray on black in most kinds with colors of the renderer's own.
#[gpui_kit::test]
fn every_text_can_be_read_in_the_dark_theme(cx: &mut TestAppContext) {
    assert_readable(ThemeMode::Dark, false, cx);
}

#[gpui_kit::test]
fn every_text_can_be_read_in_a_theme_of_the_users(cx: &mut TestAppContext) {
    assert_readable(ThemeMode::Light, true, cx);
    assert_readable(ThemeMode::Dark, true, cx);
}

/// Charts, with how many looks their parts have between them. Not a board: its
/// cards are in its columns as a flowchart's boxes are in a group.
const PARTS: [(&str, usize, &str); 8] = [
    (
        "pie",
        8,
        "pie\n \"a\": 20\n \"b\": 19\n \"c\": 18\n \"d\": 17\n \"e\": 16\n \"f\": 15\n \"g\": 14\n \"h\": 13",
    ),
    (
        "timeline",
        6,
        "timeline\n section a\n 1: x\n section b\n 2: x\n section c\n 3: x\n section d\n 4: x\n section e\n 5: x\n section f\n 6: x",
    ),
    (
        "journey",
        6,
        "journey\n section a\n x: 1: m\n section b\n x: 2: m\n section c\n x: 3: m\n section d\n x: 4: m\n section e\n x: 5: m\n section f\n x: 5: m",
    ),
    (
        "mindmap",
        7,
        "mindmap\n  root((r))\n    a\n    b\n    c\n    d\n    e\n    f",
    ),
    (
        "treemap",
        6,
        "treemap-beta\n\"a\"\n  \"x\": 9\n\"b\"\n  \"y\": 9\n\"c\"\n  \"z\": 9",
    ),
    (
        "gantt",
        4,
        "gantt\n dateFormat YYYY-MM-DD\n section s\n a :done, a1, 2020-01-01, 9d\n b :active, a2, after a1, 9d\n c :crit, a3, after a2, 9d\n d :a4, after a3, 9d",
    ),
    (
        "c4",
        2,
        "C4Context\n  System(a, \"A\")\n  System_Ext(b, \"B\")",
    ),
    ("sankey", 3, "sankey-beta\na,b,10\na,c,5"),
];

/// How far two colors have to be from each other to be told apart side by
/// side, as the distance of their red, green and blue.
const APART: f32 = 12.;

fn distance(a: Color, b: Color) -> f32 {
    let square = |i: usize| (a[i] - b[i]).powi(2);
    (square(0) + square(1) + square(2)).sqrt()
}

/// What a part looks like: its fill and its edge.
type Look = (Color, Color);

/// The looks of the parts in `group`, on `behind`.
fn looks(group: &Group, behind: Color, found: &mut Vec<Look>) {
    for node in group.children() {
        let path = match node {
            Node::Group(group) => {
                looks(group, behind, found);
                continue;
            }
            Node::Path(path) => path,
            Node::Text(_) | Node::Image(_) => continue,
        };
        let shown = |paint: &Paint, opacity: f32| {
            let Paint::Color(color) = paint else {
                return None;
            };
            let color = [color.red, color.green, color.blue].map(f32::from);
            Some([0, 1, 2].map(|i| color[i] * opacity + behind[i] * (1. - opacity)))
        };
        let area = path.abs_bounding_box();
        let Some(fill) = path.fill() else { continue };
        // Faces, dots and arrowheads tell nothing apart.
        if area.width() * area.height() < 1000. || !path.is_visible() {
            continue;
        }
        let Some(fill) = shown(fill.paint(), fill.opacity().get()) else {
            continue;
        };
        let edge = path
            .stroke()
            .and_then(|stroke| shown(stroke.paint(), stroke.opacity().get()));
        let look = (fill, edge.unwrap_or(fill));
        if look != (behind, behind) && !found.contains(&look) {
            found.push(look);
        }
    }
}

fn assert_apart(mode: ThemeMode, own: bool, cx: &mut TestAppContext) {
    let (palette, _) = colors(mode, own, cx);
    let hex = palette.background.trim_start_matches('#');
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).map_or(0., f32::from);
    let behind = [channel(0), channel(2), channel(4)];
    let mut alike = Vec::new();
    for (kind, count, source) in PARTS {
        let Some(svg) = render(source, &palette) else {
            panic!("{kind} draws");
        };
        let tree = match usvg::Tree::from_str(&svg, &usvg::Options::default()) {
            Ok(tree) => tree,
            Err(error) => panic!("{kind}: {error}"),
        };
        let mut found = Vec::new();
        looks(tree.root(), behind, &mut found);
        assert!(found.len() >= count, "{kind} has {count}: {found:.0?}");
        for (at, (fill, edge)) in found.iter().enumerate() {
            let others = found[..at].iter().copied().chain([(behind, behind)]);
            for (other, other_edge) in others {
                let apart = distance(*fill, other).max(distance(*edge, other_edge));
                if apart < APART {
                    alike.push(format!(
                        "{kind}: {fill:.0?} in {edge:.0?} and {other:.0?} in {other_edge:.0?}"
                    ));
                }
            }
        }
    }
    assert!(alike.is_empty(), "{}", alike.join("\n"));
}

// In the dark theme, the slices of a pie were near black on black.
#[gpui_kit::test]
fn the_parts_of_a_chart_can_be_told_apart(cx: &mut TestAppContext) {
    for own in [false, true] {
        assert_apart(ThemeMode::Light, own, cx);
        assert_apart(ThemeMode::Dark, own, cx);
    }
}
