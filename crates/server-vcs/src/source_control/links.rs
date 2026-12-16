//! What a link in a title's first message names, as upstream's `resolveLink` reads it
//! (`SourceControlProviderRegistry` and `GitHubSourceControlProvider`): a GitHub pull request
//! or issue on github.com, read with the GitHub client. Other forges are not ported.

use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use tern_server_text_generation::{LinkResolver, LinkSubject};
use url::Url;

use super::SourceControl;
use super::github::Host;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const READ_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: usize = 1_000_000;

/// The issues endpoint of a github.com pull request or issue link, or `None` for any other link.
/// Message text never sends the CLI's credentials anywhere else: only `https` without user info,
/// on github.com itself.
fn issue_endpoint(url: &Url) -> Option<String> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed path captures use ordered ranges and literal trailing hyphens"
    )]
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/(?:pull|issues)/([1-9][0-9]*)(?:/.*)?$")
            .expect("a valid regex")
    });
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.host_str() != Some("github.com") || url.port().is_some() {
        return None;
    }
    let captures = PATH.captures(url.path())?;
    Some(format!(
        "/repos/{}/{}/issues/{}",
        &captures[1], &captures[2], &captures[3]
    ))
}

/// `{title, body?}` with a string title and a string or null body.
fn subject(body: &Value) -> Option<LinkSubject> {
    let title = body["title"].as_str()?.to_owned();
    let body = match body.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    Some(LinkSubject { title, body })
}

impl LinkResolver for SourceControl {
    fn resolve(
        &self,
        url: &Url,
        _cwd: &str,
    ) -> Option<BoxFuture<'static, Result<LinkSubject, ()>>> {
        let endpoint = issue_endpoint(url)?;
        let reads = self.github.get().map(|(reads, _)| reads.clone());
        Some(Box::pin(async move {
            // Without the GitHub client the link reads as unavailable, as a failed read does.
            let reads = reads.ok_or(())?;
            let host = Host::parse("github.com").map_err(|_| ())?;
            let response = tokio::time::timeout(
                READ_TIMEOUT,
                reads
                    .client
                    .get_limited(&host, &endpoint, MAX_RESPONSE_BYTES),
            )
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
            subject(&response.body).ok_or(())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(link: &str) -> Option<String> {
        issue_endpoint(&Url::parse(link).unwrap())
    }

    #[test]
    fn only_github_com_pull_requests_and_issues_are_read() {
        assert_eq!(
            endpoint("https://github.com/o/r.s/pull/12/files").as_deref(),
            Some("/repos/o/r.s/issues/12")
        );
        assert_eq!(
            endpoint("https://GitHub.com/o/r/issues/3").as_deref(),
            Some("/repos/o/r/issues/3")
        );
        for refused in [
            "http://github.com/o/r/pull/1",
            "https://me:secret@github.com/o/r/pull/1",
            "https://github.com:8443/o/r/pull/1",
            "https://gitlab.com/o/r/pull/1",
            "https://github.example.com/o/r/pull/1",
            "https://github.com/o/r/pull/0",
            "https://github.com/o/r/discussions/1",
        ] {
            assert_eq!(endpoint(refused), None, "{refused}");
        }
    }
}
