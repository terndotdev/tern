//! A pull request link's key (`threadPullRequests.ts`), which the read model's links, the watch
//! and sync decisions and the GitHub reads name a pull request by.

use serde_json::Value;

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
