//! What own mode decides about the pull requests linked to threads, ported from upstream's
//! orchestration: the link keys (`threadPullRequests.ts`, kept in
//! `tern-server-projection-model`), what a watch makes of a read and the wake it sends
//! (`pullRequestWatch.ts`), and which shell commands open, push or merge a pull request. How a link's snapshot follows the host is
//! `tern-server-thread-plan-model`'s (`threads::pull_request_snapshot`).
//!
//! GitHub reads live in `source_control`. The reactors that read and dispatch live with
//! the threads (`tern-server-threads`, `threads::pull_request_sync` and `threads::pull_request_watch`).

pub mod markup;
pub mod shell;
pub mod watch;

use serde_json::Value;
/// The link keys, which `tern-server-projection-model` keeps for the decisions that read links.
pub use tern_server_projection_model::pull_requests::{Key, normalize_key};

/// What upstream's text calls its app, which own mode says as tern does (`bridge/pack.config.ts`
/// says it the same way in the packed bridge).
pub const APP_NAME: &str = "tern";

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
