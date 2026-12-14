//! A title's linked context (`resolveThreadTitleLinks` in `ThreadTitleLinks.ts`): the pull
//! requests and issues the first message links to, each summed up by the forge that reads it.

use std::sync::LazyLock;
use std::time::Duration;

use futures_util::future::{BoxFuture, join_all};
use regex::Regex;
use serde_json::json;
use url::Url;

use crate::utf16;

/// At most this many links are read for one title.
const MAX_LINKS: usize = 2;
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_TITLE_UNITS: usize = 300;
const MAX_BODY_UNITS: usize = 1_200;

/// A linked pull request's or issue's subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSubject {
    pub title: String,
    pub body: Option<String>,
}

/// Reads what a link names (`SourceControlProviderRegistry.resolveLink`).
pub trait LinkResolver: Send + Sync {
    /// The read of `url`'s subject, or `None` when no forge reads such a link. The read fails
    /// with `Err` when the subject could not be read.
    fn resolve(&self, url: &Url, cwd: &str) -> Option<BoxFuture<'static, Result<LinkSubject, ()>>>;
}

/// The links of `message` as a title's prompt carries them: each link's URL and its subject's
/// JSON, or `<url>: unavailable` when it could not be read in three seconds; `None` without a
/// link a forge reads.
pub async fn thread_title_links(
    resolver: &dyn LinkResolver,
    message: &str,
    cwd: &str,
) -> Option<String> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed HTTPS pattern uses a valid case flag and a negated delimiter class with an escaped closing bracket"
    )]
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)https://[^\s<>"')\]`]+"#).expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats one punctuation class at the end anchor"
    )]
    static TRAILING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[.,:;!?*]+$").expect("a valid regex"));
    let mut links: Vec<(String, BoxFuture<'static, Result<LinkSubject, ()>>)> = Vec::new();
    for found in LINK.find_iter(message) {
        let candidate = TRAILING.replace(found.as_str(), "");
        let Ok(mut url) = Url::parse(&candidate) else {
            continue;
        };
        url.set_fragment(None);
        url.set_query(None);
        let href = url.as_str().to_owned();
        if links.iter().any(|(known, _)| *known == href) {
            continue;
        }
        let Some(read) = resolver.resolve(&url, cwd) else {
            continue;
        };
        links.push((href, read));
        if links.len() == MAX_LINKS {
            break;
        }
    }
    if links.is_empty() {
        return None;
    }
    // Two at once, which is every link.
    let summaries = join_all(links.into_iter().map(|(url, read)| async move {
        match tokio::time::timeout(READ_TIMEOUT, read).await {
            Ok(Ok(subject)) => {
                let summary = json!({
                    "title": utf16::prefix(&subject.title, MAX_TITLE_UNITS),
                    "body": utf16::prefix(subject.body.as_deref().unwrap_or_default(), MAX_BODY_UNITS),
                });
                format!("{url}\n{summary}")
            }
            _ => format!("{url}: unavailable"),
        }
    }))
    .await;
    Some(summaries.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeResolver;

    impl LinkResolver for FakeResolver {
        fn resolve(
            &self,
            url: &Url,
            _cwd: &str,
        ) -> Option<BoxFuture<'static, Result<LinkSubject, ()>>> {
            let title = url.path().to_owned();
            Some(Box::pin(
                async move { Ok(LinkSubject { title, body: None }) },
            ))
        }
    }

    #[tokio::test]
    async fn title_links_strip_trailing_punctuation_and_skip_malformed_urls() {
        let message = "https://:bad HTTP://example.test/skip (HTTPS://example.test/issues/7!?*)";
        let context = thread_title_links(&FakeResolver, message, ".")
            .await
            .unwrap();
        let (url, summary) = context.split_once('\n').unwrap();
        assert_eq!(url, "https://example.test/issues/7");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(summary).unwrap(),
            json!({ "title": "/issues/7", "body": "" })
        );
        assert_eq!(
            thread_title_links(&FakeResolver, "https://:bad", ".").await,
            None
        );
    }
}
