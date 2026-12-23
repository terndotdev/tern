//! What the GitHub star card shows and when it asks again, apart from drawing it.
//!
//! The card asks this Mac's server whether its GitHub account starred tern, and keeps the answer
//! for a while so reopening the settings does not ask every time: a definite answer for
//! [`KNOWN_FOR`], a failure for the shorter [`FAILED_FOR`]. Only the star button stars; a check
//! never does.

use std::time::{Duration, Instant};

use tern_core::RpcError;
use tern_protocol::source_control::{
    STAR_NOT_ALLOWED, STAR_OFFLINE, STAR_RATE_LIMITED, STAR_SIGNED_OUT, StarError,
};

/// How long a starred or not-starred answer, or a missing sign-in, stands.
pub const KNOWN_FOR: Duration = Duration::from_secs(10 * 60);
/// How long a failed check stands before the card asks again.
pub const FAILED_FOR: Duration = Duration::from_secs(60);

/// Why GitHub could not answer, as the card tells the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The server could not reach GitHub.
    Offline,
    /// GitHub refused the credential, or it may not star.
    NotAllowed,
    /// GitHub's rate limit is used up for now.
    RateLimited,
    Other,
}

/// What the server said about the star.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Starred,
    NotStarred,
    /// The server has no GitHub credential.
    SignedOut,
    Failed(Problem),
}

impl Answer {
    /// The answer to a check: `Ok` with what GitHub said, or the server's error, `None` for one
    /// that is not a star error (such as a closed connection).
    pub fn from_check(reply: Result<bool, Option<StarError>>) -> Self {
        match reply {
            Ok(true) => Answer::Starred,
            Ok(false) => Answer::NotStarred,
            Err(error) => Self::from_error(error),
        }
    }

    /// The answer to a star. A server that answers `false`, as upstream's does for every
    /// failure, did not star.
    pub fn from_star(reply: Result<bool, Option<StarError>>) -> Self {
        match reply {
            Ok(true) => Answer::Starred,
            Ok(false) => Answer::Failed(Problem::Other),
            Err(error) => Self::from_error(error),
        }
    }

    fn from_error(error: Option<StarError>) -> Self {
        let Some(error) = error else {
            return Answer::Failed(Problem::Other);
        };
        match error.reason.as_str() {
            STAR_SIGNED_OUT => Answer::SignedOut,
            STAR_NOT_ALLOWED => Answer::Failed(Problem::NotAllowed),
            STAR_RATE_LIMITED => Answer::Failed(Problem::RateLimited),
            STAR_OFFLINE => Answer::Failed(Problem::Offline),
            _ => Answer::Failed(Problem::Other),
        }
    }

    fn lasts(self) -> Duration {
        match self {
            Answer::Starred | Answer::NotStarred | Answer::SignedOut => KNOWN_FOR,
            Answer::Failed(_) => FAILED_FOR,
        }
    }
}

/// The server's reply, with its error read as a star error when it is one.
/// Any other failure, such as a connection that closed before it (`None`) or
/// an older server's own error, is one the card cannot name.
pub fn reply_of(reply: Option<Result<bool, RpcError>>) -> Result<bool, Option<StarError>> {
    match reply {
        Some(Ok(starred)) => Ok(starred),
        Some(Err(RpcError::Failed(error))) => Err(serde_json::from_value(error).ok()),
        Some(Err(_)) | None => Err(None),
    }
}

/// What the card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    /// Asking for the first time, or again after a failure.
    Checking,
    /// tern cannot reach this Mac's server, which holds the GitHub connection.
    NoServer,
    /// This Mac's server has no GitHub connection.
    SignedOut,
    NotStarred,
    Starring,
    Starred,
    /// The check failed.
    CheckFailed(Problem),
    /// The star failed.
    StarFailed(Problem),
}

/// A check under way, to tell its answer from a later one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

/// The card's state, kept while tern runs.
#[derive(Debug, Default)]
pub struct StarState {
    /// The last answer and when it came.
    known: Option<(Answer, Instant)>,
    /// Moves on when a star or a retry makes a check under way out of date.
    generation: u64,
    /// The check under way.
    checking: Option<Ticket>,
    starring: bool,
    /// Why the last star failed, and when. It shows for [`FAILED_FOR`], then the card asks
    /// again.
    star_failed: Option<(Problem, Instant)>,
}

impl StarState {
    /// What the card shows at `now`, `reachable` saying whether this Mac's server is connected.
    pub fn card(&self, reachable: bool, now: Instant) -> Card {
        if !reachable {
            return Card::NoServer;
        }
        if self.starring {
            return Card::Starring;
        }
        if let Some(problem) = self.star_failed(now) {
            return Card::StarFailed(problem);
        }
        match self.known {
            // A definite answer keeps showing while it is checked again, so the card does not
            // flash.
            Some((answer, at))
                if !matches!(answer, Answer::Failed(_)) || fresh(answer, at, now) =>
            {
                match answer {
                    Answer::Starred => Card::Starred,
                    Answer::NotStarred => Card::NotStarred,
                    Answer::SignedOut => Card::SignedOut,
                    Answer::Failed(problem) => Card::CheckFailed(problem),
                }
            }
            _ => Card::Checking,
        }
    }

    /// Whether the card should ask the server now: it is reachable, nothing is under way, and
    /// the last answer is missing or has run out.
    pub fn needs_check(&self, reachable: bool, now: Instant) -> bool {
        reachable
            && self.checking.is_none()
            && !self.starring
            && self.star_failed(now).is_none()
            && self
                .known
                .is_none_or(|(answer, at)| !fresh(answer, at, now))
    }

    /// Marks a check as under way.
    pub fn begin_check(&mut self) -> Ticket {
        let ticket = Ticket(self.generation);
        self.checking = Some(ticket);
        ticket
    }

    /// Keeps a check's answer, unless a star or a retry came after the check began.
    pub fn finish_check(&mut self, ticket: Ticket, answer: Answer, now: Instant) {
        if self.checking == Some(ticket) {
            self.checking = None;
        }
        if ticket.0 == self.generation {
            self.known = Some((answer, now));
        }
    }

    /// Forgets the last answer, so the card asks again: after a failed check, or when the user
    /// goes to connect GitHub.
    pub fn forget(&mut self) {
        self.generation += 1;
        self.known = None;
        self.checking = None;
        self.star_failed = None;
    }

    /// Starts a star, if the card offers one at `now`.
    pub fn begin_star(&mut self, reachable: bool, now: Instant) -> bool {
        if !matches!(
            self.card(reachable, now),
            Card::NotStarred | Card::StarFailed(_)
        ) {
            return false;
        }
        self.generation += 1;
        self.starring = true;
        self.star_failed = None;
        true
    }

    /// Keeps what starring did.
    pub fn finish_star(&mut self, answer: Answer, now: Instant) {
        self.starring = false;
        match answer {
            Answer::Starred | Answer::SignedOut => self.known = Some((answer, now)),
            Answer::NotStarred => self.star_failed = Some((Problem::Other, now)),
            Answer::Failed(problem) => self.star_failed = Some((problem, now)),
        }
    }

    /// Why the last star failed, while that still shows.
    fn star_failed(&self, now: Instant) -> Option<Problem> {
        self.star_failed
            .filter(|(_, at)| now.saturating_duration_since(*at) < FAILED_FOR)
            .map(|(problem, _)| problem)
    }
}

fn fresh(answer: Answer, at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < answer.lasts()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(reason: &str) -> Option<StarError> {
        Some(StarError {
            reason: reason.into(),
            detail: String::new(),
        })
    }

    /// The card after a check that answered `reply`.
    fn checked(reply: Result<bool, Option<StarError>>) -> (StarState, Instant) {
        let now = Instant::now();
        let mut state = StarState::default();
        assert!(state.needs_check(true, now));
        let ticket = state.begin_check();
        state.finish_check(ticket, Answer::from_check(reply), now);
        (state, now)
    }

    #[test]
    fn the_card_follows_the_answer() {
        let now = Instant::now();
        assert_eq!(StarState::default().card(true, now), Card::Checking);
        assert_eq!(StarState::default().card(false, now), Card::NoServer);
        let cases = [
            (Ok(true), Card::Starred),
            (Ok(false), Card::NotStarred),
            (Err(error(STAR_SIGNED_OUT)), Card::SignedOut),
            (
                Err(error(STAR_OFFLINE)),
                Card::CheckFailed(Problem::Offline),
            ),
            (
                Err(error(STAR_NOT_ALLOWED)),
                Card::CheckFailed(Problem::NotAllowed),
            ),
            (
                Err(error(STAR_RATE_LIMITED)),
                Card::CheckFailed(Problem::RateLimited),
            ),
            (Err(error("failed")), Card::CheckFailed(Problem::Other)),
            (Err(error("unsupported")), Card::CheckFailed(Problem::Other)),
            (Err(None), Card::CheckFailed(Problem::Other)),
        ];
        for (reply, card) in cases {
            let (state, now) = checked(reply);
            assert_eq!(state.card(true, now), card);
            // Without this Mac's server nothing can be starred, whatever was known.
            assert_eq!(state.card(false, now), Card::NoServer);
        }
    }

    #[test]
    fn a_check_never_stars() {
        let (state, now) = checked(Ok(false));
        assert_eq!(state.card(true, now), Card::NotStarred);
        assert!(!state.starring);
        let (state, now) = checked(Ok(true));
        assert_eq!(state.card(true, now), Card::Starred);
        assert!(!state.starring);
    }

    #[test]
    fn answers_stand_for_a_while_and_failures_for_less() {
        let (state, now) = checked(Ok(false));
        assert!(!state.needs_check(true, now + KNOWN_FOR - Duration::from_secs(1)));
        assert!(state.needs_check(true, now + KNOWN_FOR));
        // While it is asked again, the card keeps the old answer.
        assert_eq!(state.card(true, now + KNOWN_FOR), Card::NotStarred);

        let (state, now) = checked(Err(error(STAR_OFFLINE)));
        assert!(!state.needs_check(true, now + FAILED_FOR - Duration::from_secs(1)));
        assert!(state.needs_check(true, now + FAILED_FOR));
        assert_eq!(state.card(true, now + FAILED_FOR), Card::Checking);

        // Nothing is asked without the server, or twice at once.
        let mut state = StarState::default();
        assert!(!state.needs_check(false, now));
        state.begin_check();
        assert!(!state.needs_check(true, now));
    }

    #[test]
    fn a_retry_asks_again() {
        let (mut state, now) = checked(Err(error(STAR_RATE_LIMITED)));
        assert!(!state.needs_check(true, now));
        state.forget();
        assert!(state.needs_check(true, now));
        assert_eq!(state.card(true, now), Card::Checking);
    }

    #[test]
    fn starring_becomes_starred() {
        let (mut state, now) = checked(Ok(false));
        assert!(state.begin_star(true, now));
        assert_eq!(state.card(true, now), Card::Starring);
        assert!(!state.begin_star(true, now), "one star at a time");
        assert!(!state.needs_check(true, now + KNOWN_FOR));
        state.finish_star(Answer::from_star(Ok(true)), now);
        assert_eq!(state.card(true, now), Card::Starred);
        assert!(!state.begin_star(true, now));
    }

    #[test]
    fn a_failed_star_says_why_and_can_be_tried_again() {
        for (reply, problem) in [
            (Err(error(STAR_NOT_ALLOWED)), Problem::NotAllowed),
            (Err(error(STAR_OFFLINE)), Problem::Offline),
            (Err(error(STAR_RATE_LIMITED)), Problem::RateLimited),
            (Err(None), Problem::Other),
            // Upstream's server answers false for a star that failed.
            (Ok(false), Problem::Other),
        ] {
            let (mut state, now) = checked(Ok(false));
            assert!(state.begin_star(true, now));
            state.finish_star(Answer::from_star(reply), now);
            assert_eq!(state.card(true, now), Card::StarFailed(problem));
            let soon = now + FAILED_FOR - Duration::from_secs(1);
            assert!(!state.needs_check(true, soon));
            // A while later the card asks again, as after a failed check.
            assert_eq!(state.card(true, now + FAILED_FOR), Card::NotStarred);
            assert!(state.needs_check(true, now + KNOWN_FOR));
            assert!(state.begin_star(true, soon));
        }
        let (mut state, now) = checked(Ok(false));
        assert!(state.begin_star(true, now));
        state.finish_star(Answer::from_star(Err(error(STAR_SIGNED_OUT))), now);
        assert_eq!(state.card(true, now), Card::SignedOut);
    }

    #[test]
    fn only_an_offered_star_starts() {
        let now = Instant::now();
        for reply in [
            Ok(true),
            Err(error(STAR_SIGNED_OUT)),
            Err(error(STAR_OFFLINE)),
        ] {
            let (mut state, now) = checked(reply);
            assert!(!state.begin_star(true, now));
        }
        assert!(!StarState::default().begin_star(true, now));
        let (mut state, now) = checked(Ok(false));
        assert!(!state.begin_star(false, now), "not without the server");
    }

    #[test]
    fn a_check_from_before_a_star_does_not_undo_it() {
        let now = Instant::now();
        let (mut state, _) = checked(Ok(false));
        let late = KNOWN_FOR + Duration::from_secs(1);
        let ticket = state.begin_check();
        assert!(state.begin_star(true, now + late));
        state.finish_star(Answer::Starred, now + late);
        state.finish_check(ticket, Answer::NotStarred, now + late);
        assert_eq!(state.card(true, now + late), Card::Starred);
        assert!(!state.needs_check(true, now + late));
    }
}
