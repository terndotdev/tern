//! What own mode decides about the pull requests linked to threads, ported from upstream's
//! orchestration: the link keys (`threadPullRequests.ts`), what a watch makes of a read and the
//! wake it sends (`pullRequestWatch.ts`), how a link's snapshot follows the host
//! (`PullRequestSyncReactor.ts`), and which shell commands open, push or merge a pull request.
//!
//! GitHub reads live in `source_control`. The reactors that read and dispatch live with
//! the threads (`tern-server-threads`, `threads::pull_request_sync` and `threads::pull_request_watch`).

pub mod markup;
pub mod shell;
pub mod sync;
pub mod watch;

use serde_json::Value;

/// What upstream's text calls its app, which own mode says as tern does (`bridge/pack.config.ts`
/// says it the same way in the packed bridge).
pub const APP_NAME: &str = "tern";

/// `normalizeThreadPullRequestKey` for a GitHub link: the host and repository trimmed and
/// lowercased. Only GitHub is ported (docs/bridge-to-rust.md, "Decided"); the hosts whose keys
/// read an authority from the URL (Azure DevOps, GitCafe) are not.
pub fn normalize_key(host: &str, repository: &str, number: u64) -> Key {
    Key {
        host: host.trim().to_lowercase(),
        repository: repository.trim().to_lowercase(),
        number,
    }
}

/// A pull request's identity on its host (`ThreadPullRequestKey`), normalized.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub host: String,
    pub repository: String,
    pub number: u64,
}

impl Key {
    /// The key of a link or command with `host`, `repository` and `number`.
    pub fn of(value: &Value) -> Option<Self> {
        Some(normalize_key(
            value.get("host")?.as_str()?,
            value.get("repository")?.as_str()?,
            value.get("number")?.as_u64()?,
        ))
    }

    /// `threadPullRequestKeyOf`: `host/repository#number`.
    pub fn text(&self) -> String {
        format!("{}/{}#{}", self.host, self.repository, self.number)
    }
}

/// The repository a thread recorded before storing a list of pull requests.
pub fn legacy_key(link: &Value) -> Option<Key> {
    let number = link["number"].as_u64()?;
    let url = link["url"].as_str()?;
    if let Some((key, _)) = shell::parse_pull_request_url(url)
        && key.number == number
    {
        return Some(key);
    }
    let url = url::Url::parse(url).ok();
    let host = url
        .as_ref()
        .and_then(url::Url::host_str)
        .unwrap_or("unknown");
    Some(normalize_key(host, link["repository"].as_str()?, number))
}

/// `visibleThreadPullRequests`: a dismissed stack layer is a tombstone, not a link.
pub fn visible(link: &Value) -> bool {
    link.get("source").and_then(Value::as_str) != Some("stack-dismissed")
}

/// `Date.parse` of an ISO time, NaN when it does not read.
pub fn date_parse(text: &str) -> f64 {
    tern_server_wire::time::parse_millis(text).map_or(f64::NAN, |millis| millis as f64)
}

/// `Math.round` of a finite number.
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// The first `units` UTF-16 code units of `text`, as `String.prototype.slice(0, units)` keeps
/// them; a pair the cut splits loses its second half.
pub fn utf16_prefix(text: &str, units: usize) -> String {
    let encoded: Vec<u16> = text.encode_utf16().take(units).collect();
    String::from_utf16_lossy(&encoded)
}
