//! How a page reads the server: one read at a time counts, the newest, so
//! an answer to a query the user has since changed is dropped when it lands.

use serde_json::Value;
use tern_core::RpcError;
use tern_protocol::pull_request_list::ListProjectError;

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
        if id != self.newest || !self.pending {
            return false;
        }
        self.pending = false;
        true
    }

    /// Whether the read out replaces the list from its first page.
    pub fn loading_first_page(&self) -> bool {
        self.pending && !self.more
    }

    /// Whether the read out loads more after what is shown.
    pub fn loading_more(&self) -> bool {
        self.pending && self.more
    }
}

/// What a page draws under its toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// A first-page read is out and there is no result or error to keep showing.
    Loading,
    /// No read gave a list: why.
    Problem,
    /// The list held has no rows because its projects could not be read.
    Failed,
    /// The list held has no rows.
    Empty,
    /// The rows held, which stay where they are while a read is out and
    /// after one fails.
    Rows,
}

impl Reads {
    /// What the page draws, from whether it holds a list, the rows of it
    /// shown, whether the last read failed and whether projects could not
    /// be read. A refresh keeps the current content, even if it is empty.
    pub fn body(&self, held: bool, shown: usize, problem: bool, failures: bool) -> Body {
        if held && shown > 0 {
            return Body::Rows;
        }
        if self.loading_first_page() && !held && !problem {
            return Body::Loading;
        }
        // A read that failed after an empty one says so, rather than
        // passing the old answer off as the new one.
        if !held || problem {
            Body::Problem
        } else if failures {
            Body::Failed
        } else {
            Body::Empty
        }
    }
}

/// Projects the server could not read for the same reason, such as GitHub
/// being signed out or out of requests, which a page names with that reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The projects' titles, in the order the server listed them.
    pub projects: Vec<String>,
    pub message: String,
}

/// The projects a list answer could not read, one line for each reason in
/// the order the server first gave it, so a sign-in every project needs
/// reads once.
pub fn failures(errors: &[ListProjectError]) -> Vec<Failure> {
    let mut failures: Vec<Failure> = Vec::new();
    for error in errors {
        match failures
            .iter_mut()
            .find(|failure| failure.message == error.message)
        {
            Some(failure) => {
                if !failure.projects.contains(&error.project_title) {
                    failure.projects.push(error.project_title.clone());
                }
            }
            None => failures.push(Failure {
                projects: vec![error.project_title.clone()],
                message: error.message.clone(),
            }),
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_reread_keeps_the_rows_and_the_first_read_shows_loading() {
        let mut reads = Reads::default();
        let first = reads.start(false);
        assert_eq!(reads.body(false, 0, false, false), Body::Loading);
        reads.finish(first);
        assert_eq!(reads.body(true, 4, false, false), Body::Rows);

        // A refresh of the same content keeps the rows held.
        let again = reads.start(false);
        assert_eq!(reads.body(true, 4, false, false), Body::Rows);
        reads.finish(again);
        assert_eq!(reads.body(true, 3, false, false), Body::Rows);

        // A read that fails keeps them too, with the problem over them.
        reads.start(false);
        assert_eq!(reads.body(true, 3, true, false), Body::Rows);
    }

    #[test]
    fn a_refresh_keeps_empty_and_failed_states_until_it_finishes() {
        let mut reads = Reads::default();
        let id = reads.start(false);
        reads.finish(id);
        assert_eq!(reads.body(true, 0, false, false), Body::Empty);
        assert_eq!(reads.body(true, 0, false, true), Body::Failed);
        assert_eq!(reads.body(true, 0, true, true), Body::Problem);
        assert_eq!(reads.body(false, 0, true, false), Body::Problem);

        let refreshed = reads.start(false);
        assert_eq!(reads.body(true, 0, false, false), Body::Empty);
        assert_eq!(reads.body(true, 0, false, true), Body::Failed);
        assert_eq!(reads.body(true, 0, true, false), Body::Problem);
        assert_eq!(reads.body(false, 0, true, false), Body::Problem);
        reads.finish(refreshed);
        assert_eq!(reads.body(true, 0, true, false), Body::Problem);

        reads.start(true);
        assert_eq!(reads.body(true, 0, false, false), Body::Empty);
    }

    #[test]
    fn projects_failing_for_one_reason_share_a_line() {
        let error = |project: &str, message: &str| ListProjectError {
            project_id: tern_protocol::ids::ProjectId(project.into()),
            project_title: project.into(),
            message: message.into(),
        };
        let sign_in = "Sign in to GitHub to read it: run gh auth login.";
        let failures = failures(&[
            error("tern", sign_in),
            error("demo", "GitHub is out of requests for now."),
            error("site", sign_in),
            error("tern", sign_in),
        ]);
        assert_eq!(
            failures,
            vec![
                Failure {
                    projects: vec!["tern".into(), "site".into()],
                    message: sign_in.into(),
                },
                Failure {
                    projects: vec!["demo".into()],
                    message: "GitHub is out of requests for now.".into(),
                },
            ]
        );
    }

    #[test]
    fn only_the_newest_read_lands() {
        let mut reads = Reads::default();
        let first = reads.start(false);
        assert!(reads.loading_first_page());
        let second = reads.start(true);
        assert!(reads.loading_more());
        assert!(!reads.finish(first));
        assert!(reads.loading_more());
        assert!(reads.finish(second));
        assert!(!reads.loading_more());
        assert!(!reads.finish(second));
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
