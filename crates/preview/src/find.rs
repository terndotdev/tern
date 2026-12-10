//! Find in page, as upstream's `PreviewFindBar`: the bar's query, the match
//! it is on and how many there are.
//!
//! Every web view runs the same script, so the counts and the highlight are
//! the same on each platform: the page's visible text is searched without
//! regard to case, every match is marked with the CSS Custom Highlight API
//! (or the one it is on is selected, where a WebKit lacks it), and the match
//! it is on is scrolled into view.

use serde::Deserialize;

/// The most matches one search marks, so a huge page cannot stall.
pub const MAX_MATCHES: usize = 1000;
/// The longest query the bar takes, as upstream's `maxLength`.
pub const MAX_QUERY: usize = 200;

/// What the bar asks the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Find {
    /// Searches for `query` from the start, on the first match.
    Search(String),
    /// The match after the one it is on, or the first after the last.
    Next,
    /// The match before it, or the last before the first.
    Previous,
    /// Takes the marks away.
    Clear,
}

/// The colors the marks take, as CSS colors, from tern's theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marks {
    pub all: String,
    pub current: String,
}

/// Where the search stands, as the page reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Found {
    /// The match it is on, from 1, or 0 with none.
    pub active: usize,
    pub matches: usize,
}

/// The bar's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindBar {
    pub open: bool,
    pub query: String,
    /// What the page last said, `None` until it answers a search.
    pub found: Option<Found>,
}

impl FindBar {
    /// What the bar shows after its query, such as `2/5`, or nothing.
    pub fn label(&self) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        let found = self.found?;
        Some(format!(
            "{}/{}",
            found.active.min(found.matches),
            found.matches
        ))
    }

    /// The query matched nothing, which the label shows in red.
    pub fn no_results(&self) -> bool {
        !self.query.is_empty() && self.found.is_some_and(|found| found.matches == 0)
    }

    /// The arrows have a match to move to.
    pub fn can_step(&self) -> bool {
        self.found.is_some_and(|found| found.matches > 0)
    }
}

/// The script that runs `find` in the page and answers a [`Found`] as JSON.
pub fn script(find: &Find, marks: &Marks) -> String {
    let (step, query) = match find {
        Find::Search(query) => ("search", query.as_str()),
        Find::Next => ("next", ""),
        Find::Previous => ("previous", ""),
        Find::Clear => ("clear", ""),
    };
    let query: String = query.chars().take(MAX_QUERY).collect();
    let json = |text: &str| serde_json::Value::String(text.to_owned()).to_string();
    format!(
        "(() => {{\n\
const step = {step}, query = {query}, all = {all}, current = {current}, max = {MAX_MATCHES};\n\
{SCRIPT}\n\
}})()",
        step = json(step),
        query = json(&query),
        all = json(&marks.all),
        current = json(&marks.current),
    )
}

/// What the page answered, or nothing for a page that could not run it.
pub fn parse(answer: &str) -> Option<Found> {
    serde_json::from_str(answer).ok()
}

const SCRIPT: &str = r#"const S = window.__ternFind || (window.__ternFind = { ranges: [], index: -1 });
const marks = typeof CSS !== "undefined" && CSS.highlights && typeof Highlight === "function";
const unmark = () => {
  if (marks) { CSS.highlights.delete("tern-find"); CSS.highlights.delete("tern-find-current"); }
};
if (step === "clear") {
  unmark(); S.ranges = []; S.index = -1;
  return JSON.stringify({ active: 0, matches: 0 });
}
if (step === "search") {
  unmark(); S.ranges = []; S.index = -1;
  const needle = query.toLowerCase();
  if (needle.length > 0 && document.body) {
    const skip = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE"]);
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        const parent = node.parentElement;
        if (!parent || skip.has(parent.tagName) || parent.getClientRects().length === 0) {
          return NodeFilter.FILTER_REJECT;
        }
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    for (let node = walker.nextNode(); node && S.ranges.length < max; node = walker.nextNode()) {
      const text = node.data.toLowerCase();
      for (let at = text.indexOf(needle); at !== -1 && S.ranges.length < max; at = text.indexOf(needle, at + needle.length)) {
        const range = document.createRange();
        range.setStart(node, at);
        range.setEnd(node, Math.min(at + needle.length, node.data.length));
        S.ranges.push(range);
      }
    }
  }
  S.index = S.ranges.length > 0 ? 0 : -1;
} else if (S.ranges.length > 0) {
  const n = S.ranges.length;
  S.index = (S.index + (step === "previous" ? n - 1 : 1)) % n;
}
if (S.index >= 0) {
  const range = S.ranges[S.index];
  if (marks) {
    let style = document.getElementById("tern-find-style");
    if (!style) {
      style = document.createElement("style");
      style.id = "tern-find-style";
      (document.head || document.documentElement).appendChild(style);
    }
    style.textContent = `::highlight(tern-find) { background-color: ${all}; } ::highlight(tern-find-current) { background-color: ${current}; }`;
    CSS.highlights.set("tern-find", new Highlight(...S.ranges));
    CSS.highlights.set("tern-find-current", new Highlight(range));
  } else {
    const selection = window.getSelection();
    if (selection) { selection.removeAllRanges(); selection.addRange(range); }
  }
  const element = range.startContainer.parentElement;
  if (element) element.scrollIntoView({ block: "center", inline: "nearest" });
}
return JSON.stringify({ active: S.index + 1, matches: S.ranges.length });"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_counts_from_one() {
        let mut bar = FindBar {
            open: true,
            query: "a".into(),
            found: None,
        };
        assert_eq!(bar.label(), None);
        bar.found = Some(Found {
            active: 2,
            matches: 5,
        });
        assert_eq!(bar.label().as_deref(), Some("2/5"));
        assert!(bar.can_step());
        bar.found = Some(Found {
            active: 0,
            matches: 0,
        });
        assert_eq!(bar.label().as_deref(), Some("0/0"));
        assert!(bar.no_results());
        assert!(!bar.can_step());
    }

    #[test]
    fn the_query_cannot_break_out_of_the_script() {
        let marks = Marks {
            all: "yellow".into(),
            current: "orange".into(),
        };
        let script = script(&Find::Search("\"; alert(1); \"".into()), &marks);
        assert!(script.contains(r#"query = "\"; alert(1); \"""#));
    }
}
