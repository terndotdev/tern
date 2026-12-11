//! GitHub search queries for the workspace's pull request and issue
//! listings: one search names many repositories, as upstream's
//! `listChangeRequestsAcross` does (`GitHubPullRequestApi.ts`, `searchQuery`).

use serde_json::Value;

/// Repositories one search names at most, upstream's `REPOSITORY_SEARCH_CHUNK`.
pub(super) const REPOSITORY_CHUNK: usize = 100;

/// What a pull request listing asks for, read from its payload.
#[derive(Debug, Default, PartialEq)]
pub(super) struct PullQuery<'a> {
    pub(super) state: &'a str,
    pub(super) involvement: &'a str,
    pub(super) text: Option<&'a str>,
    pub(super) filters: Option<&'a Value>,
}

/// What an issue listing asks for, read from its payload.
#[derive(Debug, Default, PartialEq)]
pub(super) struct IssueQuery<'a> {
    pub(super) state: &'a str,
    pub(super) involvement: &'a str,
    pub(super) text: Option<&'a str>,
    pub(super) labels: Vec<&'a str>,
    pub(super) assignee: Option<&'a str>,
    pub(super) sort: &'a str,
}

/// Whether `repository` can be named unquoted in `repo:`, so it cannot carry
/// another qualifier in with it.
pub(super) fn searchable(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    part(owner) && part(name)
}

/// The text the user typed, matched as one phrase, so it adds no qualifier.
fn phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A label or a login in a qualifier, quoted. Neither can hold a quote, so
/// one is dropped rather than let it end the value early.
fn value(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "").trim())
}

/// `me` and `@me` name the account the search runs as.
fn login(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("me") || trimmed.eq_ignore_ascii_case("@me") {
        "@me".to_owned()
    } else {
        value(trimmed.trim_start_matches('@'))
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn filter_qualifiers(filters: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for group in filters["labels"].as_array().into_iter().flatten() {
        let names: Vec<String> = strings(group).map(value).collect();
        // Commas within a qualifier mean OR to GitHub.
        if !names.is_empty() {
            out.push(format!("label:{}", names.join(",")));
        }
    }
    out.extend(strings(&filters["excludedLabels"]).map(|label| format!("-label:{}", value(label))));
    if let Some(author) = filters["author"].as_str().filter(|a| !a.trim().is_empty()) {
        out.push(format!("author:{}", login(author)));
    }
    match filters["draft"].as_str() {
        Some("only") => out.push("draft:true".to_owned()),
        Some("hide") => out.push("draft:false".to_owned()),
        _ => {}
    }
    if let Some(review) = match filters["review"].as_str() {
        Some("approved") => Some("approved"),
        Some("changes-requested") => Some("changes_requested"),
        Some("review-required") => Some("required"),
        Some("none") => Some("none"),
        _ => None,
    } {
        out.push(format!("review:{review}"));
    }
    match filters["checks"].as_str() {
        Some("passing") => out.push("status:success".to_owned()),
        Some("failing") => out.push("status:failure".to_owned()),
        _ => {}
    }
    out
}

fn repositories(repositories: &[String]) -> impl Iterator<Item = String> + '_ {
    repositories
        .iter()
        .map(|repository| format!("repo:{repository}"))
}

/// The search for a listing of pull requests in `repos`, newest update
/// first.
pub(super) fn pull_requests(query: &PullQuery<'_>, repos: &[String]) -> String {
    let mut parts = vec!["is:pr".to_owned()];
    match query.state {
        "open" => parts.push("is:open".to_owned()),
        "closed" => parts.extend(["is:closed".to_owned(), "is:unmerged".to_owned()]),
        "merged" => parts.push("is:merged".to_owned()),
        _ => {}
    }
    match query.involvement {
        "authored" => parts.push("author:@me".to_owned()),
        "reviewing" => parts.push("review-requested:@me".to_owned()),
        _ => {}
    }
    if let Some(text) = query.text.filter(|text| !text.is_empty()) {
        parts.push(phrase(text));
    }
    if let Some(filters) = query.filters {
        parts.extend(filter_qualifiers(filters));
    }
    parts.push("sort:updated-desc".to_owned());
    parts.extend(repositories(repos));
    parts.join(" ")
}

/// The search for a listing of issues in `repos`, newest first by the sort
/// asked for.
pub(super) fn issues(query: &IssueQuery<'_>, repos: &[String]) -> String {
    let mut parts = vec!["is:issue".to_owned()];
    match query.state {
        "open" => parts.push("is:open".to_owned()),
        "closed" => parts.push("is:closed".to_owned()),
        _ => {}
    }
    match query.involvement {
        "assigned" => parts.push("assignee:@me".to_owned()),
        "authored" => parts.push("author:@me".to_owned()),
        "mentioned" => parts.push("mentions:@me".to_owned()),
        _ => {}
    }
    if let Some(text) = query.text.filter(|text| !text.is_empty()) {
        parts.push(phrase(text));
    }
    parts.extend(
        query
            .labels
            .iter()
            .map(|label| format!("label:{}", value(label))),
    );
    if let Some(assignee) = query.assignee {
        parts.push(format!("assignee:{}", login(assignee)));
    }
    parts.push(if query.sort == "created" {
        "sort:created-desc".to_owned()
    } else {
        "sort:updated-desc".to_owned()
    });
    parts.extend(repositories(repos));
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn repos() -> Vec<String> {
        vec!["terndotdev/tern".to_owned(), "acme/demo".to_owned()]
    }

    #[test]
    fn a_pull_request_search_reads_state_involvement_and_every_repository() {
        let query = PullQuery {
            state: "closed",
            involvement: "reviewing",
            ..PullQuery::default()
        };
        assert_eq!(
            pull_requests(&query, &repos()),
            "is:pr is:closed is:unmerged review-requested:@me sort:updated-desc \
             repo:terndotdev/tern repo:acme/demo"
        );
    }

    #[test]
    fn typed_text_stays_one_phrase_so_it_cannot_add_a_qualifier() {
        let query = PullQuery {
            state: "all",
            involvement: "all",
            text: Some(r#"fix" repo:evil/x \"#),
            filters: None,
        };
        assert_eq!(
            pull_requests(&query, &["a/b".to_owned()]),
            r#"is:pr "fix\" repo:evil/x \\" sort:updated-desc repo:a/b"#
        );
    }

    #[test]
    fn filters_become_qualifiers_with_quotes_dropped_from_their_values() {
        let filters = json!({
            "labels": [["bug", "p\"1"], []],
            "excludedLabels": ["wontfix"],
            "author": "Me",
            "draft": "hide",
            "review": "changes-requested",
            "checks": "failing",
        });
        let query = PullQuery {
            state: "open",
            involvement: "all",
            text: None,
            filters: Some(&filters),
        };
        assert_eq!(
            pull_requests(&query, &["a/b".to_owned()]),
            "is:pr is:open label:\"bug\",\"p1\" -label:\"wontfix\" author:@me draft:false \
             review:changes_requested status:failure sort:updated-desc repo:a/b"
        );
    }

    #[test]
    fn an_issue_search_takes_every_label_and_the_sort_asked_for() {
        let query = IssueQuery {
            state: "open",
            involvement: "mentioned",
            text: Some("crash"),
            labels: vec!["bug", "good first issue"],
            assignee: Some("@octocat"),
            sort: "created",
        };
        assert_eq!(
            issues(&query, &repos()),
            "is:issue is:open mentions:@me \"crash\" label:\"bug\" label:\"good first issue\" \
             assignee:\"octocat\" sort:created-desc repo:terndotdev/tern repo:acme/demo"
        );
    }

    #[test]
    fn only_plain_owner_and_name_can_be_named_unquoted() {
        assert!(searchable("terndotdev/tern.rs"));
        assert!(!searchable("acme/demo is:closed"));
        assert!(!searchable("acme"));
        assert!(!searchable("acme/"));
        assert!(!searchable("a/b/c"));
    }
}
