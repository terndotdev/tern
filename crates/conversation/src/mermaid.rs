//! Mermaid diagrams in Markdown: which code fences hold one, and the SVG
//! each draws, in the theme's colors. They are drawn here, with no browser
//! and nothing read from the web.

use std::panic::{AssertUnwindSafe, catch_unwind};

use markdown::mdast::Node;
use selkie::diagrams::{Diagram, detect_type, parse, remove_directives};
use selkie::render::{RenderConfig, Theme, render_with_config};

mod colors;
mod flowchart;
mod labels;
mod style;
mod text;

/// The longest diagram source drawn, so a huge one cannot hold a thread on
/// its layout for long. One past it shows as its code.
pub const MAX_SOURCE: usize = 64 * 1024;

/// The source of the diagram in `node`, when it is a code fence whose
/// language is `mermaid`, as GitHub draws one.
pub fn source(node: &Node) -> Option<&str> {
    let Node::Code(code) = node else {
        return None;
    };
    is_mermaid(code.lang.as_deref()).then_some(code.value.as_str())
}

/// Whether a fence's language names Mermaid, in any case. The parser keeps
/// the rest of the info string apart, as `meta`.
pub fn is_mermaid(lang: Option<&str>) -> bool {
    lang.is_some_and(|lang| lang.trim().eq_ignore_ascii_case("mermaid"))
}

/// The theme's colors a diagram is drawn in, as CSS colors (`#rrggbb` or
/// `#rrggbbaa`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Palette {
    /// Whether the theme is dark.
    pub dark: bool,
    /// Text.
    pub text: String,
    /// Lines between shapes and the quieter text.
    pub line: String,
    /// Behind the diagram.
    pub background: String,
    /// The shapes' fill.
    pub fill: String,
    /// The shapes' and groups' borders.
    pub border: String,
    /// Behind a group, and behind a note.
    pub group: String,
    /// What tells the parts of a chart from each other.
    pub parts: [String; 6],
    /// What stands out, as a task being worked on.
    pub info: String,
    /// What is critical.
    pub danger: String,
    /// What needs attention.
    pub warning: String,
}

/// The SVG `source` draws in `palette`'s colors, on its background, or `None`
/// when it is not drawn and shows as its code instead: it is longer than
/// [`MAX_SOURCE`], it is not Mermaid the renderer reads, or the renderer fails
/// on it.
///
/// It has the background also where it shows on that color. With nothing
/// behind it, the pixels beside a line or a label are see-through and black,
/// and turn its edges darker once the window draws the picture smaller. And
/// another app would show the light lines and text of a dark theme on white.
pub fn render(source: &str, palette: &Palette) -> Option<String> {
    drawn(source, palette).map(|svg| style::on_background(svg, &palette.background))
}

/// [`render`]'s drawing, with nothing behind it.
fn drawn(source: &str, palette: &Palette) -> Option<String> {
    if source.len() > MAX_SOURCE || source.trim().is_empty() {
        return None;
    }
    let mut theme = theme(palette);
    if let Some(fonts) = text::fonts(source) {
        fonts.clone_into(&mut theme.font_family);
    }
    let config = RenderConfig {
        theme,
        ..RenderConfig::default()
    };
    // The renderer is another project's code: a diagram it cannot lay out
    // must not take the app down with it.
    catch_unwind(AssertUnwindSafe(|| {
        // An `%%{init}%%` directive would pick Mermaid's own colors over
        // the app's, so directives are left out.
        let source = remove_directives(source);
        let kind = detect_type(&source).ok()?;
        let diagram = text::spaced(kind, &source)
            .and_then(|spaced| parse(kind, &spaced).ok())
            .or_else(|| parse(kind, &source).ok())?;
        let svg = match &diagram {
            Diagram::Flowchart(db) => {
                flowchart::render(db, &config, text::has_wide(&source)).map(style::flowchart)
            }
            Diagram::Sequence(_) => render_with_config(&diagram, &config)
                .ok()
                .map(style::sequence),
            _ => render_with_config(&diagram, &config).ok(),
        }?;
        let svg = colors::finish(kind, svg, palette);
        let svg = labels::clear(kind, svg, palette);
        let svg = style::font(svg, &config.theme.font_family);
        Some(text::unspaced(&svg))
    }))
    .ok()?
}

/// The renderer's theme for `palette`: Mermaid's own light or dark one, with
/// the app's colors in it.
fn theme(palette: &Palette) -> Theme {
    let mut theme = if palette.dark {
        Theme::dark()
    } else {
        Theme::default()
    };
    let Palette {
        text,
        line,
        background,
        fill,
        border,
        group,
        ..
    } = palette;
    for color in [
        &mut theme.primary_text_color,
        &mut theme.actor_text_color,
        &mut theme.signal_color,
        &mut theme.signal_text_color,
        &mut theme.note_text_color,
        &mut theme.pie_title_text_color,
        &mut theme.pie_legend_text_color,
    ] {
        color.clone_from(text);
    }
    for color in [&mut theme.line_color, &mut theme.actor_line_color] {
        color.clone_from(line);
    }
    for color in [
        &mut theme.background,
        &mut theme.edge_label_background,
        &mut theme.pie_stroke_color,
    ] {
        color.clone_from(background);
    }
    for color in [
        &mut theme.primary_color,
        &mut theme.tertiary_color,
        &mut theme.actor_bkg,
        &mut theme.label_box_bkg_color,
    ] {
        color.clone_from(fill);
    }
    for color in [
        &mut theme.primary_border_color,
        &mut theme.cluster_border_color,
        &mut theme.actor_border,
        &mut theme.note_border_color,
        &mut theme.activation_border_color,
        &mut theme.label_box_border_color,
        &mut theme.pie_outer_stroke_color,
    ] {
        color.clone_from(border);
    }
    for color in [
        &mut theme.secondary_color,
        &mut theme.note_bkg_color,
        &mut theme.activation_bkg_color,
    ] {
        color.clone_from(group);
    }
    colors::charts(&mut theme, palette);
    theme
}

#[cfg(test)]
mod tests {
    use super::*;
    use markdown::{ParseOptions, to_mdast};

    /// A light theme's colors, or a dark one's, none of them the renderer's.
    pub(super) fn palette(dark: bool) -> Palette {
        let color = |light: &str, in_dark: &str| if dark { in_dark } else { light }.to_owned();
        let parts = [
            "#3080ff", "#0d9489", "#d97707", "#9333eb", "#e11d49", "#65a30e",
        ];
        Palette {
            dark,
            text: color("#101010", "#f0f0f1"),
            line: color("#606060", "#a0a0a1"),
            background: color("#fafafa", "#080809"),
            fill: color("#f0f0f0", "#101011"),
            border: color("#d0d0d0", "#202021"),
            group: color("#e8e8e8", "#040405"),
            parts: parts.map(str::to_owned),
            info: parts[0].to_owned(),
            danger: "#ef4445".to_owned(),
            warning: "#f59e0c".to_owned(),
        }
    }

    /// The diagrams of `markdown`'s fences, in order, as the text view
    /// parses it.
    fn diagrams(markdown: &str) -> Vec<String> {
        let mut options = ParseOptions::gfm();
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
        let Ok(root) = to_mdast(markdown, &options) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut stack = vec![&root];
        while let Some(node) = stack.pop() {
            if let Some(source) = source(node) {
                found.push(source.to_owned());
            }
            if let Some(children) = node.children() {
                stack.extend(children.iter().rev());
            }
        }
        found
    }

    #[test]
    fn only_mermaid_fences_are_diagrams() {
        let markdown = "\
# Notes

```mermaid
flowchart LR
  A --> B
```

```rust
fn main() {}
```

    indented code

```
plain
```

> ```Mermaid title=\"Flow\"
> sequenceDiagram
>   A->>B: hi
> ```

```mermaidx
graph TD
```
";
        assert_eq!(
            diagrams(markdown),
            ["flowchart LR\n  A --> B", "sequenceDiagram\n  A->>B: hi"]
        );
    }

    #[test]
    fn a_fence_names_mermaid_by_its_language_alone() {
        assert!(is_mermaid(Some("mermaid")));
        assert!(is_mermaid(Some("MERMAID")));
        assert!(!is_mermaid(Some("mermaid-js")));
        assert!(!is_mermaid(Some("")));
        assert!(!is_mermaid(None));
    }

    #[test]
    fn a_diagram_draws_in_the_palette_colors() {
        let light = palette(false);
        let Some(svg) = render("flowchart LR\n  A[Start] --> B[End]", &light) else {
            panic!("a two node flowchart draws");
        };
        assert!(svg.contains("<svg"));
        for color in [&light.text, &light.fill, &light.border, &light.background] {
            assert!(svg.contains(color.as_str()), "{color} is used");
        }
    }

    #[test]
    fn a_sequence_diagram_draws() {
        let source = "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi";
        assert!(render(source, &palette(true)).is_some());
    }

    /// Every kind of diagram the renderer draws, in Korean. It reads none in
    /// an architecture diagram but its comments.
    const KOREAN: [&str; 22] = [
        "flowchart LR\n  A[주문] -->|있음| B{확인}\n  subgraph S[묶음]\n    B\n  end",
        "sequenceDiagram\n  autonumber\n  participant A as 손님\n  A->>B: 주문\n  Note over A: 메모",
        "stateDiagram-v2\n  [*] --> A\n  A --> B : 결제",
        "classDiagram\n  class Order {\n    +String 이름\n  }\n  Order --> Pay : 요청",
        "erDiagram\n  CUSTOMER ||--o{ ORDER : \"주문\"",
        "gitGraph\n  commit id: \"시작\" tag: \"출시\"",
        "pie title 비율\n  \"러스트\" : 60\n  \"기타\" : 40",
        "gantt\n  title 일정\n  dateFormat YYYY-MM-DD\n  section 설계\n  정리 :a1, 2026-01-01, 5d",
        "journey\n  title 하루\n  section 출근\n    커피: 5: 나",
        "mindmap\n  root((과제))\n    설계",
        "timeline\n  title 연혁\n  2024 : 설립",
        "quadrantChart\n  title 순위\n  x-axis 낮음 --> 높음\n  기능: [0.3, 0.6]",
        "requirementDiagram\n  requirement r {\n    id: 1\n    text: 결제\n    risk: high\n    \
         verifymethod: test\n  }",
        "xychart-beta\n  title \"매출\"\n  x-axis [일월, 이월]\n  bar [10, 40]",
        "kanban\n  todo[할 일]\n    a[문서]",
        "block-beta\n  columns 1\n  a[\"주문\"]",
        "C4Context\n  title 구성\n  Person(u, \"손님\", \"앱을 씁니다\")",
        "architecture-beta\n  %% 저장소\n  service db(database)[Database]",
        "sankey-beta\n전기,난방,10",
        "treemap-beta\n\"매출\"\n  \"국내\": 40",
        "radar-beta\n  title 능력\n  axis a[\"속도\"], b[\"안정\"], c[\"편의\"]\n  curve x[\"현재\"]{3,4,5}",
        "packet-beta\n  title 묶음\n  0-15: \"포트\"",
    ];

    // State and C4 diagrams had text with no font of its own, which was in
    // Times New Roman, in Latin too.
    #[test]
    fn every_kind_of_diagram_is_in_a_sans_serif_font_with_its_letters() {
        for source in KOREAN {
            let Some(svg) = render(source, &palette(false)) else {
                panic!("{source:?} draws");
            };
            let Some(fonts) = text::fonts(source) else {
                panic!("Korean has fonts of its own");
            };
            assert!(
                svg.contains(&format!("\ntext {{ font-family: {fonts}; }}")),
                "{source:?}"
            );
            assert!(!svg.contains('\u{1}'), "{source:?}");
        }
        let latin = render("stateDiagram-v2\n  [*] --> A", &palette(false)).unwrap_or_default();
        assert!(latin.contains("\ntext { font-family: trebuchet ms, "));
    }

    #[test]
    fn only_a_flowchart_with_wide_letters_gets_wider_gaps_in_its_lines() {
        let gap = |source: &str| {
            let svg = render(source, &palette(false)).unwrap_or_default();
            let (before, _) = svg.split_once("\" height=\"22\" class=\"edge-label-bg\"")?;
            before.rsplit_once('"')?.1.parse::<f64>().ok()
        };
        let near = |width: Option<f64>, to: f64| width.is_some_and(|w| (w - to).abs() < 0.01);
        assert!(near(gap("flowchart LR\n  A[Order] -->|OK| B"), 22.4));
        assert!(near(gap("flowchart LR\n  A[주문] -->|OK| B"), 27.2));
        assert!(near(gap("flowchart LR\n  A[Order] -->|있음| B"), 40.));
    }

    /// How wide the drawing of `source` is.
    fn drawn_width(source: &str) -> f64 {
        let svg = render(source, &palette(false)).unwrap_or_default();
        let width = svg.split_once(" width=\"").map(|(_, rest)| rest);
        let width = width.and_then(|rest| rest.split_once('"')?.0.parse().ok());
        width.unwrap_or_else(|| panic!("{source:?} draws with a width"))
    }

    // A long Korean message ran across the lines of its sender and receiver.
    #[test]
    fn a_layout_that_counts_letters_leaves_room_for_korean_ones() {
        let message = |text: &str| format!("sequenceDiagram\n  A->>B: {text}");
        let member = |text: &str| format!("classDiagram\n  class A {{\n    +{text}\n  }}");
        for diagram in [message, member] {
            let empty = drawn_width(&diagram("a"));
            let korean = "주문을접수하고결제요청을바로보냅니다".repeat(2);
            let letters = korean.chars().count();
            let grown = drawn_width(&diagram(&korean)) - empty;
            assert!(grown > drawn_width(&diagram(&"a".repeat(letters))) - empty);
        }
    }

    #[test]
    fn source_that_is_not_mermaid_shows_as_code() {
        for source in ["this is not a diagram", "", "  \n", "flowchart LR\n--> A"] {
            assert_eq!(render(source, &palette(false)), None, "{source:?}");
        }
    }

    #[test]
    fn a_diagram_too_long_to_lay_out_is_not_drawn() {
        let source = format!(
            "flowchart LR\n{}",
            "  A --> B\n".repeat(MAX_SOURCE / 10 + 1)
        );
        assert_eq!(render(&source, &palette(false)), None);
    }
}
