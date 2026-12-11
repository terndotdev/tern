//! What the search field holds, read as GitHub reads a search: free text
//! and qualifiers such as `label:bug`, `-label:wontfix`, `author:@me`,
//! `draft:true`, `review:approved` and `status:failure`.
//!
//! Ported from `parsePullRequestQuery` in
//! `upstream/packages/client-runtime/src/pullRequestQuery.ts`. The Issues
//! page reads `label:` and `assignee:` the same way, as its own filters.

use tern_protocol::pull_request_list::{
    ChecksFilter, DraftFilter, PullRequestListFilters, ReviewFilter,
};

const MAX_VALUES: usize = 10;
const MAX_QUALIFIER: usize = 200;
const MAX_TEXT: usize = 200;

/// The search field read for the Pull Requests page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PullSearch {
    /// What is left once the qualifiers are taken out, which the host
    /// matches as one phrase.
    pub text: String,
    pub filters: PullRequestListFilters,
}

/// The search field read for the Issues page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IssueSearch {
    pub text: String,
    /// Every label an issue must carry.
    pub labels: Vec<String>,
    pub assignee: Option<String>,
}

/// The search's tokens: runs of characters that are not spaces, where a
/// quoted part may hold spaces, as `label:"good first issue"`.
fn tokens(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut quoted = false;
    for (index, ch) in raw.char_indices() {
        if ch == '"' {
            if start.is_none() {
                start = Some(index);
            }
            quoted = !quoted;
            continue;
        }
        if ch.is_whitespace() && !quoted {
            if let Some(begin) = start.take() {
                out.push(&raw[begin..index]);
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(begin) = start {
        out.push(&raw[begin..]);
    }
    out
}

/// `text` cut to `limit` characters, on a character boundary, and trimmed.
fn bounded(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn value(raw: &str) -> String {
    raw.replace('"', "").trim().to_owned()
}

/// A qualifier's comma-separated values, which GitHub reads as any of them.
fn values(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in raw.chars() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    out.push(current);
    out.into_iter()
        .map(|part| value(&part))
        .filter(|part| !part.is_empty())
        .take(MAX_VALUES)
        .map(|part| bounded(&part, MAX_QUALIFIER))
        .collect()
}

/// A token as a qualifier: whether it is negated, its key in lower case and
/// its raw value. `None` for plain text or a qualifier with no value.
fn qualifier(token: &str) -> Option<(bool, String, &str)> {
    let (negated, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let (key, raw) = rest.split_once(':')?;
    let mut chars = key.chars();
    let valid = chars.next().is_some_and(|ch| ch.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    (valid && !value(raw).is_empty()).then(|| (negated, key.to_ascii_lowercase(), raw))
}

/// GitHub's own qualifiers the page sets itself, from its state and order,
/// so a typed one is dropped rather than searched as text.
fn page_scoped(key: &str) -> bool {
    matches!(
        key,
        "is" | "archived" | "state" | "repo" | "org" | "user" | "sort"
    )
}

/// `area:ui,docs` as the labels `area:ui` and `area:docs`: each value
/// without a namespace of its own takes the qualifier's. `token` keeps the
/// key's case.
fn scoped_labels(token: &str, key: &str, raw_value: &str) -> Vec<String> {
    let name = token.trim_start_matches('-');
    let namespace = &name[..key.len()];
    values(raw_value)
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            if index > 0 && part.contains(':') {
                part
            } else {
                format!("{namespace}:{part}")
            }
        })
        .collect()
}

/// Reads the Pull Requests page's search. Two different authors cancel
/// each other out, as the listing names one.
pub fn pull_search(raw: &str) -> PullSearch {
    let mut text = Vec::new();
    let mut filters = PullRequestListFilters::default();
    // `Some(None)` once two different logins are named.
    let mut author: Option<Option<String>> = None;
    for token in tokens(raw) {
        let Some((negated, key, raw_value)) = qualifier(token) else {
            text.push(token);
            continue;
        };
        let lower = value(raw_value).to_ascii_lowercase();
        match key.as_str() {
            "label" => {
                let names = values(raw_value);
                if names.is_empty() {
                    text.push(token);
                } else if negated {
                    filters.excluded_labels.extend(names);
                } else {
                    filters.labels.push(names);
                }
            }
            "author" if !negated => {
                let login = bounded(&value(raw_value), MAX_QUALIFIER);
                let key = |login: &str| login.to_ascii_lowercase().replace("@me", "me");
                author = match author {
                    None => Some(Some(login)),
                    Some(Some(held)) if key(&held) == key(&login) => Some(Some(held)),
                    Some(_) => Some(None),
                };
            }
            "draft" if lower == "true" || lower == "false" => {
                filters.draft = Some(if (lower == "true") != negated {
                    DraftFilter::Only
                } else {
                    DraftFilter::Hide
                });
            }
            "review" if !negated => match lower.as_str() {
                "approved" => filters.review = Some(ReviewFilter::Approved),
                "changes_requested" | "changes-requested" => {
                    filters.review = Some(ReviewFilter::ChangesRequested)
                }
                "required" | "review-required" => {
                    filters.review = Some(ReviewFilter::ReviewRequired)
                }
                "none" => filters.review = Some(ReviewFilter::None),
                _ => text.push(token),
            },
            "status" | "checks" if !negated => match lower.as_str() {
                "success" | "passing" => filters.checks = Some(ChecksFilter::Passing),
                "failure" | "failing" => filters.checks = Some(ChecksFilter::Failing),
                _ => text.push(token),
            },
            // A menu qualifier with a value the menu does not have.
            "author" | "draft" | "review" | "status" | "checks" => text.push(token),
            "type" if !negated && lower == "pr" => {}
            key if page_scoped(key) => {}
            // Any other `key:value` is a scoped label such as `area:ui`, as
            // upstream reads it, unless it reads as a path.
            key if !value(raw_value).starts_with('/') => {
                let names = scoped_labels(token, key, raw_value);
                if names.is_empty() {
                    text.push(token);
                } else if negated {
                    filters.excluded_labels.extend(names);
                } else {
                    filters.labels.push(names);
                }
            }
            _ => text.push(token),
        }
    }
    filters.labels.truncate(MAX_VALUES);
    filters.excluded_labels.truncate(MAX_VALUES);
    filters.author = author.flatten();
    PullSearch {
        text: bounded(&text.join(" "), MAX_TEXT),
        filters,
    }
}

/// Reads the Issues page's search: `label:` names labels an issue must
/// carry, every one, and `assignee:` one login.
pub fn issue_search(raw: &str) -> IssueSearch {
    let mut text = Vec::new();
    let mut search = IssueSearch::default();
    for token in tokens(raw) {
        match qualifier(token) {
            Some((false, key, raw_value)) if key == "label" => {
                search.labels.extend(values(raw_value));
            }
            Some((false, key, raw_value)) if key == "assignee" => {
                search.assignee = Some(bounded(&value(raw_value), MAX_QUALIFIER));
            }
            Some((_, key, _)) if page_scoped(&key) => {}
            _ => text.push(token),
        }
    }
    search.labels.dedup();
    search.labels.truncate(20);
    search.text = bounded(&text.join(" "), MAX_TEXT);
    search
}

/// Whether the search asks for `name` as a label of its own, as the labels
/// menu checks it.
pub fn has_label(raw: &str, name: &str) -> bool {
    tokens(raw).iter().any(|token| single_label(token, name))
}

/// The search with `name` asked for as a label, or with it taken out when
/// it was, as the labels menu toggles it.
pub fn toggle_label(raw: &str, name: &str) -> String {
    let tokens = tokens(raw);
    if tokens.iter().any(|token| single_label(token, name)) {
        return tokens
            .into_iter()
            .filter(|token| !single_label(token, name))
            .collect::<Vec<_>>()
            .join(" ");
    }
    let label = if name.contains(char::is_whitespace) || name.contains(',') {
        format!("label:\"{}\"", name.replace('"', ""))
    } else {
        format!("label:{name}")
    };
    if raw.trim().is_empty() {
        label
    } else {
        format!("{} {label}", raw.trim_end())
    }
}

/// Whether `token` is `label:` naming `name` and nothing else.
fn single_label(token: &str, name: &str) -> bool {
    let Some((false, key, raw)) = qualifier(token) else {
        return false;
    };
    let names = values(raw);
    key == "label" && names.len() == 1 && names[0].eq_ignore_ascii_case(name.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_group_by_qualifier_and_a_quoted_name_keeps_its_spaces() {
        let search = pull_search(r#"crash label:bug,"good first issue" label:p1 -label:wontfix"#);
        assert_eq!(search.text, "crash");
        assert_eq!(
            search.filters.labels,
            vec![
                vec!["bug".to_owned(), "good first issue".to_owned()],
                vec!["p1".to_owned()]
            ]
        );
        assert_eq!(search.filters.excluded_labels, ["wontfix"]);
    }

    #[test]
    fn the_menus_qualifiers_become_filters_and_others_stay_text() {
        let search =
            pull_search("-draft:true review:changes_requested status:failure Area:ui,docs");
        assert_eq!(search.filters.draft, Some(DraftFilter::Hide));
        assert_eq!(search.filters.review, Some(ReviewFilter::ChangesRequested));
        assert_eq!(search.filters.checks, Some(ChecksFilter::Failing));
        assert_eq!(
            search.filters.labels,
            vec![vec!["Area:ui".to_owned(), "Area:docs".to_owned()]]
        );
        assert_eq!(pull_search("path:/src").text, "path:/src");
        assert_eq!(pull_search("draft:maybe").text, "draft:maybe");
    }

    #[test]
    fn the_page_sets_scope_and_order_itself() {
        let search = pull_search("is:open repo:a/b sort:created-asc type:pr fix");
        assert_eq!(search.text, "fix");
        assert!(search.filters.is_empty());
    }

    #[test]
    fn two_different_authors_name_none_and_the_same_one_twice_names_it() {
        assert_eq!(
            pull_search("author:@me author:me")
                .filters
                .author
                .as_deref(),
            Some("@me")
        );
        assert_eq!(pull_search("author:a author:b").filters.author, None);
        assert_eq!(pull_search("-author:a").text, "-author:a");
    }

    #[test]
    fn an_issue_search_takes_every_label_and_one_assignee() {
        let search =
            issue_search(r#"label:bug label:"needs triage" assignee:@octocat is:open slow"#);
        assert_eq!(search.labels, ["bug", "needs triage"]);
        assert_eq!(search.assignee.as_deref(), Some("@octocat"));
        assert_eq!(search.text, "slow");
    }

    #[test]
    fn the_labels_menu_adds_and_takes_out_a_label_of_its_own() {
        assert_eq!(toggle_label("flaky", "bug"), "flaky label:bug");
        assert_eq!(
            toggle_label("", "good first issue"),
            "label:\"good first issue\""
        );
        assert!(has_label("flaky label:Bug", "bug"));
        assert_eq!(
            toggle_label("flaky label:Bug author:me", "bug"),
            "flaky author:me"
        );
        // A group of labels is the user's own, which the menu leaves alone.
        assert!(!has_label("label:bug,docs", "bug"));
        assert_eq!(
            toggle_label("label:bug,docs", "bug"),
            "label:bug,docs label:bug"
        );
    }

    #[test]
    fn a_qualifier_with_no_value_is_text() {
        assert_eq!(pull_search("label: x").text, "label: x");
        assert_eq!(issue_search("label:").text, "label:");
    }
}
