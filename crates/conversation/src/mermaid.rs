//! Mermaid diagrams in Markdown: which code fences hold one, and the SVG
//! each draws, in the theme's colors. They are drawn here, with no browser
//! and nothing read from the web.

use std::panic::{AssertUnwindSafe, catch_unwind};

use markdown::mdast::Node;
use mermaid_rs_renderer::{RenderOptions, Theme, render_strict};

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
    /// Whether the theme is dark, which picks the colors of charts.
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
}

/// Why a diagram was not drawn. It shows as its code instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Its source is longer than [`MAX_SOURCE`].
    TooLarge,
    /// Its source is not Mermaid the renderer reads, and why.
    Invalid(String),
    /// The renderer failed while drawing it.
    Crashed,
}

/// The SVG `source` draws in `palette`'s colors.
pub fn render(source: &str, palette: &Palette) -> Result<String, Failure> {
    if source.len() > MAX_SOURCE {
        return Err(Failure::TooLarge);
    }
    if source.trim().is_empty() {
        return Err(Failure::Invalid(
            "unknown or missing Mermaid diagram header".to_owned(),
        ));
    }
    let options = RenderOptions {
        theme: theme(palette),
        ..RenderOptions::default()
    };
    // The renderer is another project's code: a diagram it cannot lay out
    // must not take the app down with it.
    match catch_unwind(AssertUnwindSafe(|| render_strict(source, options))) {
        Ok(Ok(svg)) => Ok(svg),
        Ok(Err(error)) => Err(Failure::Invalid(first_line(&error.to_string()))),
        Err(_) => Err(Failure::Crashed),
    }
}

/// The renderer's theme for `palette`: Mermaid's own light or dark one for
/// charts, with the app's colors for everything else.
fn theme(palette: &Palette) -> Theme {
    let mut theme = if palette.dark {
        Theme::dark()
    } else {
        Theme::modern()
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
        &mut theme.text_color,
        &mut theme.pie_title_text_color,
        &mut theme.pie_legend_text_color,
    ] {
        color.clone_from(text);
    }
    for color in [&mut theme.line_color, &mut theme.sequence_actor_line] {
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
        &mut theme.sequence_actor_fill,
        &mut theme.tertiary_color,
    ] {
        color.clone_from(fill);
    }
    for color in [
        &mut theme.primary_border_color,
        &mut theme.cluster_border,
        &mut theme.sequence_actor_border,
        &mut theme.sequence_note_border,
        &mut theme.sequence_activation_border,
        &mut theme.pie_outer_stroke_color,
    ] {
        color.clone_from(border);
    }
    for color in [
        &mut theme.secondary_color,
        &mut theme.cluster_background,
        &mut theme.sequence_note_fill,
        &mut theme.sequence_activation_fill,
    ] {
        color.clone_from(group);
    }
    theme
}

/// The first line of `message`, which says what is wrong without the rest.
fn first_line(message: &str) -> String {
    message.lines().next().unwrap_or_default().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use markdown::{ParseOptions, to_mdast};

    fn palette(dark: bool) -> Palette {
        let color = |value: &str| value.to_owned();
        Palette {
            dark,
            text: color("#101010"),
            line: color("#606060"),
            background: color("#fafafa"),
            fill: color("#f0f0f0"),
            border: color("#d0d0d0"),
            group: color("#e8e8e8"),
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
        let Ok(svg) = render("flowchart LR\n  A[Start] --> B[End]", &light) else {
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
        assert!(render(source, &palette(true)).is_ok());
    }

    #[test]
    fn source_that_is_not_mermaid_shows_as_code_and_says_why() {
        for source in ["this is not a diagram", "", "  \n", "flowchart LR\n--> A"] {
            match render(source, &palette(false)) {
                Err(Failure::Invalid(why)) => {
                    assert!(!why.is_empty() && !why.contains('\n'), "{why:?}");
                }
                other => panic!("{source:?} drew: {other:?}"),
            }
        }
    }

    #[test]
    fn a_diagram_too_long_to_lay_out_is_not_drawn() {
        let source = format!(
            "flowchart LR\n{}",
            "  A --> B\n".repeat(MAX_SOURCE / 10 + 1)
        );
        assert_eq!(render(&source, &palette(false)), Err(Failure::TooLarge));
    }
}
