//! Names for the commits of a git graph that its source leaves without one.
//!
//! The renderer makes such a name from the system's clock, which the standard
//! library has none of in a browser: reading it there ends the module. So a
//! browser's build writes the names into the source first. Every other build
//! leaves them to the renderer.

use std::hash::{DefaultHasher, Hash, Hasher};

use super::style::{class, map_tags};
use super::text::SPACER;

/// A commit, merge or cherry-pick that is being read.
struct Statement {
    /// How many `id`s it has so far.
    ids: usize,
    /// How many it has once it has a name of its own.
    enough: usize,
    /// What a name given to it begins with.
    mark: Option<char>,
    /// Where what there is of it ends, in the source with the names.
    end: usize,
}

/// `source`, a git graph, with a name for each commit, merge and cherry-pick
/// that has none: its number and seven hex digits, as Mermaid gives it. The same
/// source gets the same ones.
///
/// A merge without a name shows none, but one with a name does. Those given here
/// begin with a [`SPACER`], for [`unlabeled`] to know them by.
///
/// It reads the source as the renderer's grammar does, which also takes several
/// statements on one line, and a text in quotes that goes on over the next.
pub(super) fn named(source: &str) -> String {
    let mut named = String::with_capacity(source.len() * 2);
    let mut statement: Option<Statement> = None;
    let mut number = 0;
    // The option whose text comes next, and whether the next word is a branch.
    let (mut option, mut branch) = ("", false);
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let (token, after) = rest.split_at(token_length(rest, first));
        let mut ends = first == '\n' || token.starts_with("%%");
        let mut begun = None;
        if is_word(first) {
            let keyword = token.to_ascii_lowercase();
            if std::mem::take(&mut branch) {
                // A branch can have the name of a keyword.
            } else if after.trim_start_matches([' ', '\t']).starts_with(':') {
                option = token;
            } else {
                // The first `id` of a cherry-pick is of the commit it takes.
                begun = match keyword.as_str() {
                    "commit" => Some((1, None)),
                    "merge" => Some((1, Some(SPACER))),
                    "cherry-pick" => Some((2, None)),
                    _ => None,
                };
                branch = matches!(keyword.as_str(), "branch" | "checkout" | "switch" | "merge");
                ends = begun.is_some() || branch;
            }
        } else if first == '"'
            && std::mem::take(&mut option).eq_ignore_ascii_case("id")
            && let Some(statement) = &mut statement
        {
            statement.ids += 1;
        }
        if ends && let Some(ended) = statement.take() {
            name(&mut named, &ended, source, number);
            number += 1;
        }
        named.push_str(token);
        if let Some((enough, mark)) = begun {
            statement = Some(Statement {
                ids: 0,
                enough,
                mark,
                end: 0,
            });
        }
        if !first.is_whitespace()
            && let Some(statement) = &mut statement
        {
            statement.end = named.len();
        }
        rest = after;
    }
    if let Some(ended) = statement {
        name(&mut named, &ended, source, number);
    }
    named
}

/// Writes a name for `statement`, the one of this `number` in `source`, into
/// `named` if it has none.
fn name(named: &mut String, statement: &Statement, source: &str, number: usize) {
    if statement.ids + 1 != statement.enough {
        return;
    }
    let mut hasher = DefaultHasher::new();
    (source, number).hash(&mut hasher);
    let digits = hasher.finish() & 0xfff_ffff;
    let mark = statement.mark.map(String::from).unwrap_or_default();
    let name = format!(" id: \"{mark}{number}-{digits:07x}\"");
    named.insert_str(statement.end, &name);
}

fn is_word(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-' | '/' | '.')
}

/// How long what `rest` begins with is, whose first letter is `first`: a comment, a
/// text in quotes, a title or a description for who does not see the diagram, a
/// word, or any other letter.
fn token_length(rest: &str, first: char) -> usize {
    let until = |end: char| rest.find(end).unwrap_or(rest.len());
    if rest.starts_with("%%") {
        return until('\n');
    }
    if first == '"' {
        return rest[1..].find('"').map_or(rest.len(), |end| end + 2);
    }
    if !is_word(first) {
        return first.len_utf8();
    }
    let length = rest.find(|letter| !is_word(letter)).unwrap_or(rest.len());
    let (word, after) = rest.split_at(length);
    let is = |keyword| word.eq_ignore_ascii_case(keyword);
    match after.trim_start_matches([' ', '\t']).chars().next() {
        Some(':') if is("accTitle") || is("accDescr") => until('\n'),
        Some('{') if is("accDescr") => until('}'),
        _ => length,
    }
}

/// `svg`, the drawing of a [`named`] source, without the labels of the merges that
/// had no name.
pub(super) fn unlabeled(svg: &str) -> String {
    let texts = svg.split("class=\"commit-label\"").skip(1);
    let hidden: Vec<bool> = texts
        .map(|text| {
            text.split_once('>')
                .is_some_and(|(_, label)| label.starts_with(SPACER))
        })
        .collect();
    // All the boxes come first and then all the texts, both in the order of the commits.
    let (mut boxes, mut texts) = (hidden.iter(), hidden.iter());
    map_tags(svg, |tag| {
        let hidden = if class(tag, "commit-label-bkg").is_some() {
            boxes.next()
        } else if class(tag, "commit-label").is_some() {
            texts.next()
        } else {
            None
        };
        let (name, attributes) = tag.split_once(' ')?;
        (hidden == Some(&true)).then(|| format!("{name} display=\"none\" {attributes}"))
    })
}

#[cfg(test)]
mod tests {
    use selkie::diagrams::{Diagram, git, parse};
    #[cfg(not(target_family = "wasm"))]
    use selkie::render::{RenderConfig, render_with_config};

    use super::*;

    const GRAPH: &str = "\
gitGraph
  commit
  commit id: \"start\" %% with a name
  commit \"id: in a message\" tag: \"v1\"
  branch fix %% commit
  commit type: HIGHLIGHT %% id: \"none\"
  checkout main
  merge fix
  merge fix id: \"joined\" tag: \"v2\"
  cherry-pick id: \"start\"
  cherry-pick id: \"start\" id: \"again\"
";

    fn commits(source: &str) -> git::GitGraphDb {
        let Ok(Diagram::Git(graph)) = parse(selkie::diagrams::DiagramType::Git, source) else {
            panic!("{source:?} is a git graph");
        };
        graph
    }

    /// What the labels of the drawing of `source` say, and how many boxes are behind them.
    #[cfg(not(target_family = "wasm"))]
    fn labels(source: &str) -> (Vec<String>, usize) {
        let drawing = render_with_config(&Diagram::Git(commits(source)), &RenderConfig::default());
        let svg = unlabeled(&drawing.unwrap_or_else(|error| panic!("it draws: {error}")));
        let shown = |class: &str| {
            let tags = svg.split('<').filter(|tag| tag.contains(class));
            let shown: Vec<&str> = tags
                .filter(|tag| !tag.contains("display=\"none\""))
                .collect();
            shown
        };
        let texts = shown("class=\"commit-label\"").into_iter();
        let texts = texts.filter_map(|tag| Some(tag.split_once('>')?.1.to_owned()));
        (texts.collect(), shown("class=\"commit-label-bkg\"").len())
    }

    // A browser showed a git graph as its code unless every commit had a name.
    #[test]
    fn each_commit_has_a_name_and_keeps_the_one_it_had() {
        let named = named(GRAPH);
        let graph = commits(&named);
        let commits = graph.get_commits();
        assert_eq!(commits.len(), 8);
        assert!(commits.values().all(|commit| commit.custom_id), "{named}");
        for name in ["start", "joined", "again"] {
            assert!(commits.contains_key(name), "{name} stays");
        }
        let message = commits.values().find(|commit| !commit.message.is_empty());
        assert!(message.is_some_and(|commit| commit.message == "id: in a message"));
    }

    #[test]
    fn a_source_gets_the_same_names_each_time() {
        assert_eq!(named(GRAPH), named(GRAPH));
        assert_ne!(named("gitGraph\ncommit"), named("gitGraph\n  commit"));
    }

    #[test]
    fn a_graph_with_all_its_names_stays_as_it_is() {
        let source = "gitGraph LR:\r\n  commit id:\"a\"\r\n  branch b\r\n  commit ID : \"c\"";
        assert_eq!(named(source), source);
    }

    // Each of these has a commit without a name where a look at the lines alone misses it, or
    // finds one that is none. Not in a browser, where the renderer cannot name them by itself.
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_source_is_read_as_the_renderer_reads_it() {
        for source in [
            "gitGraph: commit\n  commit",
            "gitGraph LR: commit commit",
            "gitGraph\n  commit\"a\"\n  commit tag:\"b\"type:REVERSE",
            "gitGraph\n  commit msg: \"a\n b\"\n  commit",
            "gitGraph\n  commit msg: \"a\n b\" id: \"c\"\n  commit",
            "gitGraph\n  accTitle: a \" commit\n  accDescr {\n  commit \"\n  }\n  commit",
            "gitGraph\n  commit\n  branch commit\n  commit\n  checkout main\n  merge commit",
        ] {
            let own = commits(source);
            let named = commits(&named(source));
            let sorted = |graph: &git::GitGraphDb| {
                let mut commits: Vec<_> = graph.get_commits().values().cloned().collect();
                commits.sort_by_key(|commit| commit.seq);
                commits
            };
            let (own, named) = (sorted(&own), sorted(&named));
            assert_eq!(own.len(), named.len(), "{source:?}");
            for (own, named) in own.iter().zip(&named) {
                let number = format!("{}-", own.seq);
                assert!(
                    own.custom_id && own.id == named.id
                        || named.id.trim_start_matches(SPACER).starts_with(&number),
                    "{source:?}: {} for {}",
                    named.id,
                    own.id
                );
                assert!(named.custom_id, "{source:?}");
                assert_eq!(
                    (&own.message, &own.tags, own.commit_type, &own.branch),
                    (
                        &named.message,
                        &named.tags,
                        named.commit_type,
                        &named.branch
                    ),
                    "{source:?}"
                );
            }
        }
    }

    // Not in a browser, for the same reason.
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn the_labels_are_those_the_renderer_shows_by_itself() {
        let (own, own_boxes) = labels(GRAPH);
        let (named, named_boxes) = labels(&named(GRAPH));
        // The names it makes itself differ in their digits.
        let number = |label: &String| label.split('-').next().unwrap_or_default().to_owned();
        assert_eq!(
            named.iter().map(number).collect::<Vec<_>>(),
            own.iter().map(number).collect::<Vec<_>>()
        );
        assert_eq!((named_boxes, own.len()), (own_boxes, 5));
    }
}
