//! How the page reads the server: only the newest read lands, the answer it
//! shows stays while another is read, and what it draws in each state.

use serde_json::Value;
use tern_core::RpcError;
use tern_protocol::usage::{READ_INVALID_WINDOW, UsageSummary, UsageSummaryInput};

/// Why a read gave nothing to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The server does not know `server.getUsageSummary`: an upstream
    /// server or a tern older than the usage reader.
    Unsupported,
    /// The server answered in a contract version this client does not sum.
    Incompatible { version: u32 },
    /// No server is connected.
    Offline,
    /// The server could not read usage, in its own words.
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

/// The words a `UsageReadError` carries: its `detail`, else `message`.
fn detail(value: &Value) -> String {
    let reason = value["reason"].as_str();
    ["detail", "message"]
        .iter()
        .find_map(|field| {
            value[*field]
                .as_str()
                .filter(|text| !text.trim().is_empty())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| match reason {
            Some(READ_INVALID_WINDOW) => "The period asked for is not a valid window.".into(),
            _ => "The server could not read usage.".into(),
        })
}

/// An answer and the window it answers.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub input: UsageSummaryInput,
    pub summary: UsageSummary,
}

/// What the page draws under its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    /// A read is out and there is no answer to keep showing.
    Loading,
    /// No read gave an answer: why.
    Problem,
    /// The answer has no tokens for the providers shown.
    Empty,
    /// No server is picked, so there is nothing to read.
    Unselected,
    /// The answer, which stays where it is while a read is out and after
    /// one fails.
    Overview,
}

/// The page's reads: which is the newest, whether it is out, the answer
/// shown and why the last read failed.
#[derive(Debug, Clone, Default)]
pub struct Reads {
    newest: u64,
    pending: bool,
    shown: Option<Answer>,
    problem: Option<Problem>,
}

impl Reads {
    /// Starts a read, which outdates any read still out.
    pub fn start(&mut self) -> u64 {
        self.newest += 1;
        self.pending = true;
        self.newest
    }

    /// Takes read `id`'s outcome if it is the newest, and says whether it
    /// was. An answer in a contract this client does not sum is a problem,
    /// and the answer shown before it stays.
    pub fn finish(&mut self, id: u64, outcome: Result<Answer, Problem>) -> bool {
        if id != self.newest {
            return false;
        }
        self.pending = false;
        match outcome {
            Ok(answer) if !crate::summary::compatible(answer.summary.contract_version) => {
                self.problem = Some(Problem::Incompatible {
                    version: answer.summary.contract_version,
                });
            }
            Ok(answer) => {
                self.problem = None;
                self.shown = Some(answer);
            }
            Err(problem) => self.problem = Some(problem),
        }
        true
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn shown(&self) -> Option<&Answer> {
        self.shown.as_ref()
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    /// Whether the answer shown is for another window than `asked`, while
    /// the read for it is out, so its figures show faded.
    pub fn showing_other(&self, asked: &UsageSummaryInput) -> bool {
        self.pending
            && self
                .shown
                .as_ref()
                .is_some_and(|shown| &shown.input != asked)
    }

    /// What the page draws, given whether the answer shown has tokens for
    /// the providers shown.
    pub fn body(&self, has_tokens: bool) -> Body {
        match &self.shown {
            Some(_) if has_tokens => Body::Overview,
            Some(_) => Body::Empty,
            None if self.pending && self.problem.is_none() => Body::Loading,
            None => Body::Problem,
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;
    use serde_json::json;
    use tern_protocol::usage::{CONTRACT_VERSION, PRICING_UNAVAILABLE, UsagePricing};

    use super::*;
    use crate::period::{Period, window};

    fn answer(period: Period, version: u32) -> Answer {
        let now: Timestamp = "2026-12-12T03:00:00Z".parse().unwrap();
        let input = window(period, now, &TimeZone::UTC, "UTC");
        Answer {
            summary: UsageSummary {
                contract_version: version,
                read_at: "2026-12-12T03:00:00.000Z".into(),
                time_zone: "UTC".into(),
                since_day: input.since_day.clone(),
                until_day: input.until_day.clone(),
                buckets: vec![],
                sources: vec![],
                pricing: UsagePricing {
                    status: PRICING_UNAVAILABLE.into(),
                    source: "none".into(),
                    fetched_at: None,
                    known_models: 0,
                },
                scan_duration_ms: 1,
                model_filter: None,
                access_requests: None,
            },
            input,
        }
    }

    #[test]
    fn the_first_read_shows_loading_and_a_reread_keeps_the_answer() {
        let mut reads = Reads::default();
        let first = reads.start();
        assert_eq!(reads.body(false), Body::Loading);
        assert!(reads.finish(first, Ok(answer(Period::Month, CONTRACT_VERSION))));
        assert_eq!(reads.body(true), Body::Overview);

        // Another period: the month's answer stays, faded, until the week's lands.
        let week = answer(Period::Week, CONTRACT_VERSION);
        let again = reads.start();
        assert_eq!(reads.body(true), Body::Overview);
        assert!(reads.showing_other(&week.input));
        reads.finish(again, Ok(week.clone()));
        assert!(!reads.showing_other(&week.input));
        assert_eq!(reads.shown(), Some(&week));

        // A refresh that fails keeps the answer, with the problem over it.
        let failed = reads.start();
        assert!(!reads.showing_other(&week.input));
        reads.finish(failed, Err(Problem::Offline));
        assert_eq!(reads.body(true), Body::Overview);
        assert_eq!(reads.problem(), Some(&Problem::Offline));
        assert_eq!(reads.shown(), Some(&week));
    }

    #[test]
    fn an_empty_answer_stays_visible_while_rereading_and_after_a_failure() {
        let mut reads = Reads::default();
        let id = reads.start();
        reads.finish(id, Ok(answer(Period::Week, CONTRACT_VERSION)));
        assert_eq!(reads.body(false), Body::Empty);
        let again = reads.start();
        assert_eq!(reads.body(false), Body::Empty);
        reads.finish(again, Err(Problem::Failed("disk".into())));
        assert_eq!(reads.body(false), Body::Empty);
        assert_eq!(reads.problem(), Some(&Problem::Failed("disk".into())));
    }

    #[test]
    fn retrying_the_first_failure_keeps_the_problem_visible() {
        let mut never = Reads::default();
        let id = never.start();
        never.finish(id, Err(Problem::Failed("disk".into())));
        assert_eq!(never.body(false), Body::Problem);
        let retry = never.start();
        assert_eq!(never.body(false), Body::Problem);
        never.finish(retry, Ok(answer(Period::Week, CONTRACT_VERSION)));
        assert_eq!(never.body(false), Body::Empty);
    }

    #[test]
    fn only_the_newest_read_lands() {
        let mut reads = Reads::default();
        let first = reads.start();
        let second = reads.start();
        assert!(!reads.finish(first, Ok(answer(Period::Month, CONTRACT_VERSION))));
        assert!(reads.pending());
        assert_eq!(reads.shown(), None);
        assert!(reads.finish(second, Ok(answer(Period::Week, CONTRACT_VERSION))));
        assert!(!reads.pending());
    }

    #[test]
    fn an_answer_this_client_cannot_sum_is_a_problem_and_keeps_the_old_one() {
        let mut reads = Reads::default();
        let id = reads.start();
        reads.finish(id, Ok(answer(Period::Month, CONTRACT_VERSION)));
        let id = reads.start();
        reads.finish(id, Ok(answer(Period::Week, CONTRACT_VERSION + 1)));
        assert_eq!(
            reads.problem(),
            Some(&Problem::Incompatible {
                version: CONTRACT_VERSION + 1
            })
        );
        assert_eq!(reads.shown().unwrap().input.since_day, "2026-11-13");
    }

    #[test]
    fn a_failure_reads_as_its_detail_and_an_unknown_method_as_unsupported() {
        let failed = RpcError::Failed(json!({
            "_tag": "UsageReadError", "reason": "scanFailed", "detail": "Could not list files."
        }));
        assert_eq!(
            Problem::of(&failed),
            Problem::Failed("Could not list files.".into())
        );
        let bare = RpcError::Failed(json!({ "_tag": "UsageReadError", "reason": "invalidWindow" }));
        assert_eq!(
            Problem::of(&bare),
            Problem::Failed("The period asked for is not a valid window.".into())
        );
        assert_eq!(
            Problem::of(&RpcError::Defect(json!("unknown tag"))),
            Problem::Unsupported
        );
    }
}
