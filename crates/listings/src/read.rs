//! How a page reads the server: one read at a time counts, the newest, so
//! an answer to a query the user has since changed is dropped when it lands.

use serde_json::Value;
use tern_core::RpcError;

/// How a page lays its rows out: in groups under headings, or one list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Grouped,
    List,
}

/// Why a read gave nothing to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The server does not know the method: an upstream server, or an older
    /// tern.
    Unsupported,
    /// No server is connected.
    Offline,
    /// The server said why, in its own words.
    Failed(String),
}

impl Problem {
    pub fn of(error: &RpcError) -> Self {
        match error {
            RpcError::Defect(_) => Self::Unsupported,
            RpcError::Closed(_) | RpcError::Interrupted => Self::Offline,
            RpcError::Failed(value) => Self::Failed(detail(value)),
            other => Self::Failed(other.to_string()),
        }
    }
}

/// The words a failure carries: `detail`, else `message`, else its tag.
fn detail(value: &Value) -> String {
    ["detail", "message", "_tag"]
        .iter()
        .find_map(|field| {
            value[*field]
                .as_str()
                .filter(|text| !text.trim().is_empty())
        })
        .unwrap_or("The server could not answer.")
        .to_owned()
}

/// Which read is the newest, and whether it is still out.
#[derive(Debug, Clone, Default)]
pub struct Reads {
    newest: u64,
    pending: bool,
    /// Whether the read out loads more after what is shown.
    more: bool,
}

impl Reads {
    /// Starts a read, which outdates any read still out.
    pub fn start(&mut self, more: bool) -> u64 {
        self.newest += 1;
        self.pending = true;
        self.more = more;
        self.newest
    }

    /// Whether the answer to read `id` should be taken in, and marks it in.
    pub fn finish(&mut self, id: u64) -> bool {
        if id != self.newest {
            return false;
        }
        self.pending = false;
        true
    }

    /// Whether a read is out.
    pub fn loading(&self) -> bool {
        self.pending
    }

    /// Whether the read out loads more after what is shown.
    pub fn loading_more(&self) -> bool {
        self.pending && self.more
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_the_newest_read_lands() {
        let mut reads = Reads::default();
        let first = reads.start(false);
        let second = reads.start(true);
        assert!(reads.loading_more());
        assert!(!reads.finish(first));
        assert!(reads.loading());
        assert!(reads.finish(second));
        assert!(!reads.loading());
    }

    #[test]
    fn a_failure_reads_as_its_detail_and_an_unknown_method_as_unsupported() {
        let failed = RpcError::Failed(json!({"_tag": "X", "detail": "GitHub could not be read."}));
        assert_eq!(
            Problem::of(&failed),
            Problem::Failed("GitHub could not be read.".into())
        );
        assert_eq!(
            Problem::of(&RpcError::Defect(json!("unknown tag"))),
            Problem::Unsupported
        );
    }
}
