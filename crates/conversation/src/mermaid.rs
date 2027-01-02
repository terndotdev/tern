//! Mermaid diagrams in Markdown: which code fences hold one. What draws them is a
//! crate of its own, `tern-mermaid`, so that what a page in a browser loads for
//! every conversation goes without it (docs/web.md).

use markdown::mdast::Node;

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

#[cfg(test)]
mod tests {
    use super::*;
    use markdown::{ParseOptions, to_mdast};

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
}
