//! Which Claude account tern switches to, and when. The user keeps the
//! accounts in an order. When the account in use hits its limit, tern
//! switches to the first account in that order that has room. It can also
//! go back up the order: once an account above the one in use, which tern
//! saw at its limit, has room again, it switches to the highest such
//! account.
//!
//! A switch away from a limit happens at once, since the turns running on
//! that account fail anyway. Going back up the order waits until no Claude
//! turn runs on a server on this Mac, but only for [`WAIT_FOR_TURNS`]:
//! agents that keep turns running all the time would hold it back for good.
//! A turn running through a switch finishes on the account it started with,
//! and the thread's next turn uses the new one. A switch the user makes
//! happens at once. Changing the order never switches by itself.
//!
//! Codex and Google accounts are provider instances of their own, which the
//! model picker chooses between, so none of this applies to them.

use crate::claude_accounts::{Account, COOLDOWN, RESUME_AFTER};
use jiff::{SignedDuration, Timestamp};
use tern_protocol::shell::ThreadShell;

/// Why tern switches on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The account in use is at its limit.
    Limit,
    /// A higher account's limit reset.
    Back,
}

/// Where to go when the active account is at its limit.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick<'a> {
    /// The first other account with room.
    Switch(&'a Account),
    /// Every other account is full too, with when the soonest one has room
    /// again, if any says.
    AllLimited(Option<Timestamp>),
    /// No other account is kept.
    NoOther,
}

/// The account to switch to from `active` at `now`: the first other one
/// with room among `accounts`, which are in the user's order. An account
/// whose limits tern has not seen counts as having room.
pub fn pick<'a>(accounts: &'a [Account], active: Option<&str>, now: Timestamp) -> Pick<'a> {
    let others: Vec<&Account> = accounts
        .iter()
        .filter(|account| Some(account.id.as_str()) != active)
        .collect();
    if others.is_empty() {
        return Pick::NoOther;
    }
    match others.iter().find(|account| account.has_room(now)) {
        Some(account) => Pick::Switch(account),
        None => Pick::AllLimited(others.iter().filter_map(|a| a.room_at(now)).min()),
    }
}

/// The accounts Claude can switch to other than `active`, as a switch menu
/// lists them: the first with room, which an automatic switch goes to, then
/// the rest in the user's order. One that needs signing in is left out before
/// the first is chosen, so it does not take that place from one with room.
pub fn others<'a>(
    accounts: &'a [Account],
    active: Option<&str>,
    now: Timestamp,
) -> Vec<&'a Account> {
    let mut others: Vec<&Account> = accounts
        .iter()
        .filter(|account| account.signed_in() && Some(account.id.as_str()) != active)
        .collect();
    if let Some(at) = others.iter().position(|account| account.has_room(now)) {
        others[..=at].rotate_right(1);
    }
    others
}

/// Moves account `id` to `slot` in `accounts`, the gap before the account
/// at that index, or after the last one at `accounts.len()`, as a drop
/// between rows puts it. Returns whether the order changed; a slot right
/// above or below the account itself leaves it where it is.
pub fn move_account(accounts: &mut [Account], id: &str, slot: usize) -> bool {
    let Some(at) = accounts.iter().position(|account| account.id == id) else {
        return false;
    };
    let slot = slot.min(accounts.len());
    if slot < at {
        accounts[slot..=at].rotate_right(1);
    } else if slot > at + 1 {
        accounts[at..slot].rotate_left(1);
    } else {
        return false;
    }
    true
}

/// Whether `account` was at its limit when tern last saw its limits: a
/// window was full then, whether or not it has reset since.
fn was_full(account: &Account) -> bool {
    account
        .limits
        .as_ref()
        .is_some_and(|limits| limits.windows.iter().any(|w| w.used_percent >= 100.))
}

/// Going back up the user's order once a higher account's limit resets.
/// tern goes back only to an account it saw at its limit, so leaving an
/// account by hand while it has room, or moving an account up, does not
/// bring tern to it. An account below the one in use never pulls tern down.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReturnToHigher {
    /// The accounts tern saw at their limit, until it is on them again with
    /// room or on a higher account.
    armed: Vec<String>,
}

impl ReturnToHigher {
    /// Starts from the accounts as tern saved them: an account saved at its
    /// limit is one to go back to, even if it reset while tern was closed.
    pub fn loaded(accounts: &[Account]) -> Self {
        Self {
            armed: accounts
                .iter()
                .filter(|account| was_full(account))
                .map(|account| account.id.clone())
                .collect(),
        }
    }

    /// Takes in a new order. Only the accounts still at their limit stay
    /// ones to go back to, so the change itself never switches.
    pub fn reordered(&mut self, accounts: &[Account], now: Timestamp) {
        self.armed = accounts
            .iter()
            .filter(|account| !account.has_room(now))
            .map(|account| account.id.clone())
            .collect();
    }

    fn arm(&mut self, id: &str) {
        if !self.armed.iter().any(|armed| armed == id) {
            self.armed.push(id.to_owned());
        }
    }

    /// Takes in the accounts with `active` signed in at `now`, and returns
    /// the account to go back to: the highest above `active` that tern saw
    /// at its limit and that has room again.
    pub fn observe<'a>(
        &mut self,
        accounts: &'a [Account],
        active: Option<&str>,
        now: Timestamp,
    ) -> Option<&'a Account> {
        for account in accounts.iter().filter(|account| !account.has_room(now)) {
            self.arm(&account.id);
        }
        let active = active?;
        // An account tern does not keep has every kept one above it.
        let place = accounts.iter().position(|account| account.id == active);
        if let Some(place) = place
            && accounts[place].has_room(now)
        {
            // On it with room: leaving it, or one below it, again is the
            // user's choice. Those still full stay armed.
            self.armed.retain(|id| {
                accounts
                    .iter()
                    .position(|account| account.id == *id)
                    .is_none_or(|at| at < place || !accounts[at].has_room(now))
            });
        }
        accounts[..place.unwrap_or(accounts.len())]
            .iter()
            .find(|account| account.has_room(now) && self.armed.contains(&account.id))
    }

    /// The highest account above `active` with room that tern does not go
    /// back to, since it did not see it at its limit: the user left it with
    /// room, or tern never read its limits. Said in the switch log, so a
    /// switch the user expected can be traced.
    pub fn passed_over<'a>(
        &self,
        accounts: &'a [Account],
        active: Option<&str>,
        now: Timestamp,
    ) -> Option<&'a Account> {
        let place = accounts
            .iter()
            .position(|account| Some(account.id.as_str()) == active)?;
        accounts[..place]
            .iter()
            .find(|account| account.has_room(now) && !self.armed.contains(&account.id))
    }
}

/// Whether a Claude turn is under way on `threads`, those `is_claude` runs
/// on Claude: about to start, running, or waiting on the user mid-turn.
pub fn turn_running<'a>(
    threads: impl IntoIterator<Item = &'a ThreadShell>,
    is_claude: impl Fn(&ThreadShell) -> bool,
) -> bool {
    threads.into_iter().any(|thread| {
        thread.status.is_live()
            && thread.archived_at.is_none()
            && thread.deleted_at.is_none()
            && is_claude(thread)
    })
}

/// How long after an account's reset tern counts it as having room, so the
/// reset has happened on Anthropic's side as well.
pub const AFTER_RESET: SignedDuration = SignedDuration::from_secs(30);

/// How long going back up the order waits for the Claude turns running to
/// end before it switches anyway. The turns survive the switch: each
/// finishes on the account it started with, its next turn runs on the new
/// one, and only that turn's first request misses the prompt cache. Ten
/// minutes lets most turns
/// end, while agents that always have one running still get the account
/// back soon after it resets.
pub const WAIT_FOR_TURNS: SignedDuration = SignedDuration::from_secs(10 * 60);

/// When to resume a run a usage limit stopped at `now`, after tern switched
/// away from a limit at `switched`: a turn that ran on through the switch
/// finishes on the old account, so it may still stop on its limit, and it
/// carries on with the runs the switch resumes, its next turn on the new
/// account. `None` once the switch's [`COOLDOWN`] has passed, when a
/// stop is the new account's own limit and owes a switch of its own.
pub fn late_stop_resume(switched: Option<Timestamp>, now: Timestamp) -> Option<Timestamp> {
    let switched = switched?;
    let cooldown = SignedDuration::try_from(COOLDOWN).ok()?;
    let resume = SignedDuration::try_from(RESUME_AFTER).ok()?;
    (now.duration_since(switched) < cooldown).then(|| (switched + resume).max(now))
}

/// When `account`'s limits were read.
fn checked_at(account: &Account) -> Option<Timestamp> {
    account.limits.as_ref()?.checked_at.parse().ok()
}

/// Since when tern waited for an account to reset when it last ran: every
/// account was saved at its limit, so it had nothing to switch to. That is
/// the earliest those limits were read. `None` when an account was saved
/// with room, or its limits unknown, since tern would have switched to it.
pub fn waiting_when_saved(accounts: &[Account]) -> Option<Timestamp> {
    if accounts.is_empty() {
        return None;
    }
    accounts
        .iter()
        .map(|account| checked_at(account).filter(|_| was_full(account)))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()
}

/// What tern knows when it decides on an automatic switch.
#[derive(Debug, Clone, Copy)]
pub struct Situation<'a> {
    /// The accounts, in the user's order.
    pub accounts: &'a [Account],
    pub active: Option<&'a str>,
    pub now: Timestamp,
    /// The higher account to go back to, when the setting is on and
    /// [`ReturnToHigher::observe`] names it.
    pub back_to: Option<&'a Account>,
    /// Whether a Claude turn runs on a server on this Mac ([`turn_running`]),
    /// which holds going back up the order.
    pub turn_running: bool,
}

/// What to do now.
#[derive(Debug, PartialEq)]
pub enum Next<'a, R> {
    Nothing,
    /// Going back to `to` waits for the turns under way to end, or for
    /// `until`, when it switches anyway.
    Wait {
        to: &'a Account,
        until: Timestamp,
    },
    /// Switch to `to`, then resume `resume`.
    Switch {
        to: &'a Account,
        resume: Vec<R>,
        reason: Reason,
        /// Whether it gave up waiting for the turns under way.
        gave_up: bool,
    },
    /// The account in use has room again before any other: resume `resume`
    /// on it, at once, since Claude stays in the same folder.
    Resume(Vec<R>),
    /// Every account is at its limit, the one in use included. The runs to
    /// resume wait, with when tern looks again: the soonest reset, plus
    /// [`AFTER_RESET`], if any account says when it resets. Otherwise tern
    /// looks again when limits arrive.
    AllLimited(Option<Timestamp>),
}

/// An automatic switch tern owes: a limit it has not switched away from
/// yet, with the turns it stopped, which are resumed after the switch.
#[derive(Debug)]
pub struct Pending<R> {
    limited: bool,
    resume: Vec<R>,
    /// Every account was at its limit.
    waiting: Option<Waiting>,
    /// Since when going back up the order waits for the turns under way.
    held: Option<Timestamp>,
}

/// Waiting for an account to reset.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Waiting {
    /// When the account in use was last known at its limit.
    since: Timestamp,
    /// When tern looks again, if an account says when it resets.
    wake: Option<Timestamp>,
}

impl<R> Default for Pending<R> {
    fn default() -> Self {
        Self {
            limited: false,
            resume: Vec::new(),
            waiting: None,
            held: None,
        }
    }
}

impl<R: PartialEq> Pending<R> {
    /// Notes that the account in use hit its limit, stopping `resume`.
    pub fn limit_hit(&mut self, resume: impl IntoIterator<Item = R>) {
        self.limited = true;
        for run in resume {
            if !self.resume.contains(&run) {
                self.resume.push(run);
            }
        }
    }

    /// Whether a limit waits to be switched away from.
    pub fn is_limited(&self) -> bool {
        self.limited
    }

    /// Whether every account is at its limit, with when tern looks again
    /// if an account says when it resets.
    pub fn all_limited(&self) -> Option<Option<Timestamp>> {
        self.waiting.map(|waiting| waiting.wake)
    }

    /// Takes back the wait tern was in when it closed
    /// ([`waiting_when_saved`]), since `since`, with the runs a limit
    /// stopped then.
    pub fn restore(&mut self, since: Timestamp, resume: impl IntoIterator<Item = R>) {
        let before = self.resume.len();
        for run in resume {
            if !self.resume.contains(&run) {
                self.resume.push(run);
            }
        }
        if self.resume.len() == before && self.waiting.is_none() {
            return;
        }
        let since = self
            .waiting
            .map_or(since, |waiting| waiting.since.min(since));
        self.waiting = Some(Waiting { since, wake: None });
    }

    /// Drops what it owes, as when the user switched by hand.
    pub fn clear(&mut self) {
        self.limited = false;
        self.resume.clear();
        self.waiting = None;
        self.held = None;
    }

    /// What to do in `now`: switch away from a limit at once, or else go
    /// back to a higher account once no Claude turn runs, or after
    /// [`WAIT_FOR_TURNS`]. When every account is at its limit, it waits for
    /// the first to reset, by the order when several do at once, and
    /// resumes the stopped runs on it: after a switch, or at once when it
    /// is the account in use.
    pub fn next<'a>(&mut self, now: Situation<'a>) -> Next<'a, R> {
        let since = match (self.limited, self.waiting) {
            // A new limit: the account in use is at it now.
            (true, _) => now.now,
            (false, Some(waiting)) => waiting.since,
            (false, None) => {
                let Some(to) = now.back_to else {
                    self.held = None;
                    return Next::Nothing;
                };
                let until = *self.held.get_or_insert(now.now) + WAIT_FOR_TURNS;
                if now.turn_running && now.now < until {
                    return Next::Wait { to, until };
                }
                self.held = None;
                return Next::Switch {
                    to,
                    resume: Vec::new(),
                    reason: Reason::Back,
                    gave_up: now.turn_running,
                };
            }
        };
        // A limit goes first: the turns on the account in use fail anyway.
        self.held = None;
        self.limited = false;
        // Waiting, an account counts as reset a little after its reset time.
        let at = if self.waiting.is_some() {
            now.now.checked_sub(AFTER_RESET).unwrap_or(now.now)
        } else {
            now.now
        };
        let active = now
            .active
            .and_then(|id| now.accounts.iter().find(|account| account.id == id));
        // The account in use has room again only once tern sees it reset:
        // it was full with a known reset when tern began to wait, or limits
        // read since say it has room. Older limits may predate its limit.
        let active_reset = active.is_some_and(|account| {
            account.has_room(at)
                && (account.room_at(since).is_some()
                    || checked_at(account).is_some_and(|checked| checked > since))
        });
        let from = if active_reset { None } else { now.active };
        match pick(now.accounts, from, at) {
            Pick::Switch(to) => {
                self.waiting = None;
                let resume = std::mem::take(&mut self.resume);
                if Some(to.id.as_str()) == now.active {
                    Next::Resume(resume)
                } else {
                    Next::Switch {
                        to,
                        resume,
                        reason: Reason::Limit,
                        gave_up: false,
                    }
                }
            }
            Pick::AllLimited(_) | Pick::NoOther => {
                let wake = now
                    .accounts
                    .iter()
                    .filter_map(|account| account.room_at(at))
                    .min()
                    .map(|reset| reset + AFTER_RESET);
                self.waiting = Some(Waiting { since, wake });
                Next::AllLimited(wake)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::claude_accounts::{Accounts, KnownLimits, KnownWindow};
    use serde_json::json;
    use tern_protocol::shell::ShellThreadStatus;

    use super::*;

    const NOW: &str = "2026-12-01T12:00:00Z";
    const BEFORE: &str = "2026-12-01T11:00:00Z";
    const LATER: &str = "2026-12-01T13:00:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// An account with one window per `(used, resets)`; none means its
    /// limits are unknown.
    fn account(id: &str, windows: &[(f64, Option<&str>)]) -> Account {
        Account {
            id: id.to_owned(),
            label: None,
            email: Some(format!("{id}@example.com")),
            organization: None,
            home: crate::claude_accounts::Home::Default,
            comparison_limits: None,
            limits: (!windows.is_empty()).then(|| KnownLimits {
                checked_at: BEFORE.to_owned(),
                windows: windows
                    .iter()
                    .enumerate()
                    .map(|(index, (used, resets))| KnownWindow {
                        id: format!("w{index}"),
                        kind: "session".to_owned(),
                        label: "Session".to_owned(),
                        used_percent: *used,
                        resets_at: resets.map(str::to_owned),
                        checked_at: None,
                    })
                    .collect(),
            }),
            plan: None,
        }
    }

    fn picked(pick: Pick<'_>) -> Option<&str> {
        match pick {
            Pick::Switch(account) => Some(account.id.as_str()),
            _ => None,
        }
    }

    fn ids(accounts: &[Account]) -> Vec<&str> {
        accounts.iter().map(|account| account.id.as_str()).collect()
    }

    #[test]
    fn the_pick_is_the_first_other_account_with_room() {
        let accounts = [
            account("a", &[]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[(60., None)]),
            account("d", &[(20., None)]),
        ];
        let now = at(NOW);
        // Unknown limits count as room.
        assert_eq!(picked(pick(&accounts, Some("d"), now)), Some("a"));
        // The full one is passed over, and the active one is never picked,
        // however much more room one further down has.
        assert_eq!(picked(pick(&accounts, Some("a"), now)), Some("c"));
    }

    #[test]
    fn with_every_other_account_full_the_pick_says_when_the_soonest_has_room() {
        let accounts = [
            account("a", &[(10., None)]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[(100., Some("2026-12-01T12:30:00Z"))]),
        ];
        let now = at(NOW);
        assert_eq!(
            pick(&accounts, Some("a"), now),
            Pick::AllLimited(Some(at("2026-12-01T12:30:00Z")))
        );
        assert_eq!(pick(&accounts[..1], Some("a"), now), Pick::NoOther);
        // One has room when its last full window resets, and one that does
        // not say when is never the soonest.
        let accounts = [
            account("a", &[(100., Some("2026-12-01T12:15:00Z"))]),
            account(
                "b",
                &[
                    (100., Some("2026-12-01T12:30:00Z")),
                    (100., Some("2026-12-01T16:00:00Z")),
                    (50., Some("2026-12-01T20:00:00Z")),
                ],
            ),
            account("c", &[(100., Some(LATER))]),
            account("d", &[(100., None)]),
        ];
        assert_eq!(
            pick(&accounts, Some("a"), now),
            Pick::AllLimited(Some(at(LATER)))
        );
        assert_eq!(pick(&accounts[3..], Some("a"), now), Pick::AllLimited(None));
        // A window that has reset counts as empty.
        let reset = [account("a", &[]), account("b", &[(100., Some(BEFORE))])];
        assert_eq!(picked(pick(&reset, Some("a"), now)), Some("b"));
    }

    #[test]
    fn the_menu_lists_the_first_with_room_first_then_the_users_order() {
        let accounts = [
            account("a", &[(100., Some(LATER))]),
            account("b", &[(90., None)]),
            account("c", &[(10., None)]),
            account("d", &[]),
        ];
        let now = at(NOW);
        let listed: Vec<&str> = others(&accounts, Some("d"), now)
            .into_iter()
            .map(|account| account.id.as_str())
            .collect();
        assert_eq!(listed, ["b", "a", "c"]);
    }

    /// A signed-out account above the others, whose limits tern had not seen,
    /// used to be chosen and then left out, so a full one came first.
    #[test]
    fn a_signed_out_account_does_not_leave_a_full_one_first_in_the_menu() {
        let signed_out = Account {
            home: crate::claude_accounts::Home::SignedOut,
            ..account("out", &[])
        };
        let accounts = Accounts {
            accounts: vec![
                signed_out,
                account("full", &[(100., Some(LATER))]),
                account("room", &[(40., None)]),
                account("active", &[]),
            ],
            ..Accounts::default()
        };
        let now = at(NOW);
        let listed = others(&accounts.accounts, Some("active"), now);
        let listed: Vec<&str> = listed.iter().map(|account| account.id.as_str()).collect();
        assert_eq!(listed, ["room", "full"]);
        // An automatic switch goes to the same one.
        assert_eq!(
            picked(pick(&accounts.switchable(), Some("active"), now)),
            Some("room")
        );
    }

    #[test]
    fn moving_an_account_puts_it_where_it_is_dropped() {
        let mut accounts = [
            account("a", &[]),
            account("b", &[]),
            account("c", &[]),
            account("d", &[]),
        ];
        // Up, to the top.
        assert!(move_account(&mut accounts, "c", 0));
        assert_eq!(ids(&accounts), ["c", "a", "b", "d"]);
        // Down, between two others: the gap before d.
        assert!(move_account(&mut accounts, "c", 3));
        assert_eq!(ids(&accounts), ["a", "b", "c", "d"]);
        // To the end, and a slot past it counts as the end.
        assert!(move_account(&mut accounts, "a", 4));
        assert_eq!(ids(&accounts), ["b", "c", "d", "a"]);
        assert!(move_account(&mut accounts, "b", 99));
        assert_eq!(ids(&accounts), ["c", "d", "a", "b"]);
        // Right above or below itself, or an unknown account: no change.
        assert!(!move_account(&mut accounts, "d", 1));
        assert!(!move_account(&mut accounts, "d", 2));
        assert!(!move_account(&mut accounts, "x", 0));
        assert_eq!(ids(&accounts), ["c", "d", "a", "b"]);
    }

    #[test]
    fn tern_goes_back_to_the_first_account_once_its_limit_resets() {
        let full = [account("a", &[(100., Some(LATER))]), account("b", &[])];
        let mut back = ReturnToHigher::default();
        // Full: tern stays on the other account.
        assert_eq!(back.observe(&full, Some("b"), at(NOW)), None);
        // Reset: back to it.
        let back_to = back.observe(&full, Some("b"), at("2026-12-01T13:00:01Z"));
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("a"));
        // Signed out: nothing to go back from.
        assert_eq!(back.observe(&full, None, at("2026-12-01T13:00:01Z")), None);
        // Once on it again, tern no longer goes back to it.
        let fresh = [account("a", &[(5., None)]), account("b", &[])];
        assert_eq!(back.observe(&fresh, Some("a"), at(LATER)), None);
        assert_eq!(back.observe(&fresh, Some("b"), at(LATER)), None);
    }

    #[test]
    fn leaving_an_account_with_room_is_not_undone() {
        let accounts = [account("a", &[(40., None)]), account("b", &[])];
        let mut back = ReturnToHigher::loaded(&accounts);
        assert_eq!(back.observe(&accounts, Some("b"), at(NOW)), None);
        assert_eq!(back, ReturnToHigher::default());
        let passed = back.passed_over(&accounts, Some("b"), at(NOW));
        assert_eq!(passed.map(|a| a.id.as_str()), Some("a"));
        assert_eq!(back.passed_over(&accounts, Some("a"), at(NOW)), None);
    }

    #[test]
    fn an_account_saved_full_is_gone_back_to_after_a_restart() {
        // It reset while tern was closed.
        let accounts = [account("a", &[(100., Some(BEFORE))]), account("b", &[])];
        let mut back = ReturnToHigher::loaded(&accounts);
        let back_to = back.observe(&accounts, Some("b"), at(NOW));
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("a"));
    }

    #[test]
    fn changing_the_order_never_switches() {
        let mut accounts = [account("a", &[]), account("b", &[(100., Some(BEFORE))])];
        let mut back = ReturnToHigher::loaded(&accounts);
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW)), None);
        // b was full and has reset: moving it to the top does not go to it.
        move_account(&mut accounts, "b", 0);
        back.reordered(&accounts, at(NOW));
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW)), None);
        // A first account still full is gone back to once it resets.
        let mut accounts = [account("a", &[]), account("b", &[(100., Some(LATER))])];
        move_account(&mut accounts, "b", 0);
        back.reordered(&accounts, at(NOW));
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW)), None);
        let back_to = back.observe(&accounts, Some("a"), at("2026-12-01T13:00:01Z"));
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("b"));
    }

    fn back_to<'a>(
        back: &mut ReturnToHigher,
        accounts: &'a [Account],
        active: &str,
        now: &str,
    ) -> Option<&'a str> {
        back.observe(accounts, Some(active), at(now))
            .map(|account| account.id.as_str())
    }

    #[test]
    fn tern_goes_back_to_the_highest_account_that_reset() {
        let (soon, later) = ("2026-12-01T12:30:00Z", "2026-12-01T14:00:00Z");
        let accounts = [
            account("a", &[(100., Some(later))]),
            account("b", &[(100., Some(soon))]),
            account("c", &[(100., Some(soon))]),
            account("d", &[(20., None)]),
        ];
        let mut back = ReturnToHigher::default();
        assert_eq!(back_to(&mut back, &accounts, "d", NOW), None);
        // b and c reset: the higher of them.
        assert_eq!(
            back_to(&mut back, &accounts, "d", "2026-12-01T12:31:00Z"),
            Some("b")
        );
        // On b, c below it no longer pulls, and a is still full.
        assert_eq!(
            back_to(&mut back, &accounts, "b", "2026-12-01T12:31:00Z"),
            None
        );
        // a resets: up to it.
        assert_eq!(
            back_to(&mut back, &accounts, "b", "2026-12-01T14:01:00Z"),
            Some("a")
        );
        assert_eq!(
            back_to(&mut back, &accounts, "a", "2026-12-01T14:01:00Z"),
            None
        );
        // Left by hand while every account has room: nothing to go back to.
        assert_eq!(
            back_to(&mut back, &accounts, "d", "2026-12-01T14:01:00Z"),
            None
        );
    }

    #[test]
    fn an_account_below_the_one_in_use_never_pulls_tern_down() {
        let accounts = [
            account("a", &[(30., None)]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[]),
        ];
        let mut back = ReturnToHigher::default();
        assert_eq!(back_to(&mut back, &accounts, "a", NOW), None);
        // b reset while tern was on a, above it.
        assert_eq!(
            back_to(&mut back, &accounts, "a", "2026-12-01T13:00:01Z"),
            None
        );
        // Switching down to c by hand does not bring tern back to b.
        assert_eq!(
            back_to(&mut back, &accounts, "c", "2026-12-01T13:00:01Z"),
            None
        );
    }

    fn thread(status: &str, instance: &str) -> ThreadShell {
        serde_json::from_value(json!({
            "id": "t", "projectId": "p", "title": "t",
            "modelSelection": {"instanceId": instance, "model": "m"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": status,
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": BEFORE, "updatedAt": BEFORE,
            "archivedAt": null, "deletedAt": null,
            "providerInstanceId": instance,
        }))
        .unwrap()
    }

    fn claude(thread: &ThreadShell) -> bool {
        thread.provider_instance_id.as_deref() == Some("claudeAgent")
    }

    #[test]
    fn only_a_live_claude_turn_holds_a_switch_back() {
        for status in ["running", "starting", "preparing", "queued", "waiting"] {
            let threads = [thread(status, "claudeAgent")];
            assert!(turn_running(&threads, claude), "{status}");
        }
        let threads = [
            thread("failed", "claudeAgent"),
            thread("completed", "claudeAgent"),
            thread("idle", "claudeAgent"),
            thread("running", "codex"),
        ];
        assert!(!turn_running(&threads, claude));
        let mut deleted = thread("running", "claudeAgent");
        deleted.deleted_at = Some(BEFORE.to_owned());
        assert!(!turn_running([&deleted], claude));
        assert_eq!(deleted.status, ShellThreadStatus::Running);
    }

    fn situation<'a>(
        accounts: &'a [Account],
        back_to: Option<&'a Account>,
        turn_running: bool,
    ) -> Situation<'a> {
        Situation {
            accounts,
            active: Some("a"),
            now: at(NOW),
            back_to,
            turn_running,
        }
    }

    fn switched_to<'a, R>(next: &Next<'a, R>) -> Option<(&'a str, bool)> {
        match next {
            Next::Switch { to, reason, .. } => Some((to.id.as_str(), *reason == Reason::Back)),
            _ => None,
        }
    }

    #[test]
    fn a_limit_switches_at_once_with_turns_running() {
        let accounts = [account("a", &[(100., Some(LATER))]), account("b", &[])];
        let mut pending = Pending::default();
        assert_eq!(
            pending.next(situation(&accounts, None, true)),
            Next::Nothing
        );

        // Two turns stop before tern looks: both resume, each once.
        pending.limit_hit(["run-1"]);
        pending.limit_hit(["run-2", "run-1"]);
        let next = pending.next(situation(&accounts, None, true));
        assert_eq!(switched_to(&next), Some(("b", false)));
        let Next::Switch {
            resume, gave_up, ..
        } = next
        else {
            unreachable!()
        };
        assert_eq!(resume, ["run-1", "run-2"]);
        assert!(!gave_up);
        // Owed once.
        assert!(!pending.is_limited());
        assert_eq!(
            pending.next(situation(&accounts, None, true)),
            Next::Nothing
        );
    }

    #[test]
    fn a_turn_stopped_just_after_a_limit_switch_resumes_with_the_others() {
        let switched = at(NOW);
        // Stopped 2 seconds after: resumed with the others, 5 seconds in.
        assert_eq!(
            late_stop_resume(Some(switched), at("2026-12-01T12:00:02Z")),
            Some(at("2026-12-01T12:00:05Z"))
        );
        // Stopped 50 seconds after: at once, the next turn uses the new one.
        assert_eq!(
            late_stop_resume(Some(switched), at("2026-12-01T12:00:50Z")),
            Some(at("2026-12-01T12:00:50Z"))
        );
        // A minute on, a stop is the new account's own limit.
        assert_eq!(
            late_stop_resume(Some(switched), at("2026-12-01T12:01:00Z")),
            None
        );
        assert_eq!(late_stop_resume(None, at(NOW)), None);
    }

    fn at_time<'a>(accounts: &'a [Account], now: &str) -> Situation<'a> {
        Situation {
            now: at(now),
            ..situation(accounts, None, false)
        }
    }

    fn wake(reset: &str) -> Option<Timestamp> {
        Some(at(reset) + AFTER_RESET)
    }

    #[test]
    fn a_limit_with_no_room_anywhere_keeps_the_runs_until_one_resets() {
        let accounts = [
            account("a", &[(100., Some("2026-12-01T14:00:00Z"))]),
            account("b", &[(100., Some(LATER))]),
        ];
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::AllLimited(wake(LATER))
        );
        assert_eq!(pending.all_limited(), Some(wake(LATER)));
        // A turn that stops while tern waits joins the others.
        pending.limit_hit(["run-2"]);
        assert_eq!(
            pending.next(at_time(&accounts, "2026-12-01T12:10:00Z")),
            Next::AllLimited(wake(LATER))
        );
        // Not right at the reset, but a little after it.
        assert_eq!(
            pending.next(at_time(&accounts, LATER)),
            Next::AllLimited(wake(LATER))
        );
        let next = pending.next(at_time(&accounts, "2026-12-01T13:00:30Z"));
        assert_eq!(switched_to(&next), Some(("b", false)));
        let Next::Switch { resume, .. } = next else {
            unreachable!()
        };
        assert_eq!(resume, ["run-1", "run-2"]);
        assert_eq!(pending.all_limited(), None);
    }

    #[test]
    fn the_account_in_use_resetting_first_resumes_without_a_switch() {
        let accounts = [
            account("a", &[(100., Some("2026-12-01T12:30:00Z"))]),
            account("b", &[(100., Some(LATER))]),
        ];
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::AllLimited(wake("2026-12-01T12:30:00Z"))
        );
        // Turns running do not hold it: they fail on the limit as well.
        let mut busy = at_time(&accounts, "2026-12-01T12:31:00Z");
        busy.turn_running = true;
        assert_eq!(pending.next(busy), Next::Resume(vec!["run-1"]));
        assert_eq!(pending.next(busy), Next::Nothing);
    }

    #[test]
    fn several_accounts_resetting_at_once_go_by_the_order() {
        let reset = "2026-12-01T12:30:00Z";
        let accounts = [
            account("c", &[(100., Some(reset))]),
            account("a", &[(100., Some(reset))]),
            account("b", &[(100., Some(reset))]),
        ];
        let after = "2026-12-01T12:31:00Z";
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        pending.next(at_time(&accounts, NOW));
        let next = pending.next(at_time(&accounts, after));
        assert_eq!(switched_to(&next), Some(("c", false)));
        // The account in use first in the order: no switch.
        let mut accounts = accounts;
        move_account(&mut accounts, "a", 0);
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        pending.next(at_time(&accounts, NOW));
        assert_eq!(
            pending.next(at_time(&accounts, after)),
            Next::Resume(vec!["run-1"])
        );
    }

    #[test]
    fn the_account_in_use_needs_limits_read_after_its_limit() {
        // Its limits were read before it hit the limit, so they show room.
        let mut accounts = [
            account("a", &[(80., None)]),
            account("b", &[(100., Some(LATER))]),
        ];
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::AllLimited(wake(LATER))
        );
        assert_eq!(
            pending.next(at_time(&accounts, "2026-12-01T12:20:00Z")),
            Next::AllLimited(wake(LATER))
        );
        // Limits read since say it has room.
        accounts[0].limits.as_mut().unwrap().checked_at = "2026-12-01T12:15:00Z".to_owned();
        accounts[0].limits.as_mut().unwrap().windows[0].used_percent = 3.;
        assert_eq!(
            pending.next(at_time(&accounts, "2026-12-01T12:20:00Z")),
            Next::Resume(vec!["run-1"])
        );
    }

    #[test]
    fn with_no_reset_known_tern_waits_for_limits_without_spinning() {
        let mut accounts = [account("a", &[(100., None)]), account("b", &[(100., None)])];
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        for _ in 0..3 {
            assert_eq!(
                pending.next(situation(&accounts, None, false)),
                Next::AllLimited(None)
            );
        }
        // b's limits come in with room.
        accounts[1].limits.as_mut().unwrap().windows[0].used_percent = 0.;
        let next = pending.next(at_time(&accounts, "2026-12-01T12:05:00Z"));
        assert_eq!(switched_to(&next), Some(("b", false)));
    }

    #[test]
    fn a_single_account_waits_for_its_own_reset() {
        let accounts = [account("a", &[(100., Some(LATER))])];
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::AllLimited(wake(LATER))
        );
        assert_eq!(
            pending.next(at_time(&accounts, "2026-12-01T13:01:00Z")),
            Next::Resume(vec!["run-1"])
        );
    }

    #[test]
    fn a_restart_while_every_account_was_full_takes_the_wait_back() {
        // Saved full, read at 11:00. b reset at 11:30 while tern was closed.
        let accounts = [
            account("a", &[(100., Some(LATER))]),
            account("b", &[(100., Some("2026-12-01T11:30:00Z"))]),
        ];
        let since = waiting_when_saved(&accounts);
        assert_eq!(since, Some(at(BEFORE)));
        let mut pending = Pending::default();
        pending.restore(since.unwrap(), ["run-1"]);
        let next = pending.next(situation(&accounts, None, false));
        assert_eq!(switched_to(&next), Some(("b", false)));

        // a, the account in use, reset first: resumed on it.
        let accounts = [
            account("a", &[(100., Some("2026-12-01T11:30:00Z"))]),
            account("b", &[(100., Some(LATER))]),
        ];
        let mut pending = Pending::default();
        pending.restore(waiting_when_saved(&accounts).unwrap(), ["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::Resume(vec!["run-1"])
        );

        // Neither reset yet: the wait goes on.
        let accounts = [
            account("a", &[(100., Some(LATER))]),
            account("b", &[(100., Some(LATER))]),
        ];
        let mut pending = Pending::default();
        pending.restore(waiting_when_saved(&accounts).unwrap(), ["run-1"]);
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::AllLimited(wake(LATER))
        );
    }

    #[test]
    fn a_restart_takes_nothing_back_unless_every_account_was_full() {
        let one_with_room = [
            account("a", &[(100., Some(LATER))]),
            account("b", &[(40., None)]),
        ];
        assert_eq!(waiting_when_saved(&one_with_room), None);
        let one_unknown = [account("a", &[(100., Some(LATER))]), account("b", &[])];
        assert_eq!(waiting_when_saved(&one_unknown), None);
        assert_eq!(waiting_when_saved(&[]), None);
        // Nothing stopped: nothing to wait for.
        let mut pending: Pending<&str> = Pending::default();
        pending.restore(at(BEFORE), []);
        assert_eq!(pending.all_limited(), None);
    }

    #[test]
    fn going_back_waits_for_the_running_turns_and_gives_way_to_a_limit() {
        let accounts = [account("b", &[]), account("a", &[(100., Some(LATER))])];
        let first = &accounts[0];
        let mut pending: Pending<&str> = Pending::default();
        let until = at(NOW) + WAIT_FOR_TURNS;
        assert_eq!(
            pending.next(situation(&accounts, Some(first), true)),
            Next::Wait { to: first, until }
        );
        let next = pending.next(situation(&accounts, Some(first), false));
        assert_eq!(switched_to(&next), Some(("b", true)));
        assert!(matches!(next, Next::Switch { gave_up: false, .. }));

        // A wait that runs past the cap switches anyway.
        let mut busy = situation(&accounts, Some(first), true);
        assert_eq!(pending.next(busy), Next::Wait { to: first, until });
        busy.now = at("2026-12-01T12:09:59Z");
        assert_eq!(pending.next(busy), Next::Wait { to: first, until });
        busy.now = until;
        let next = pending.next(busy);
        assert_eq!(switched_to(&next), Some(("b", true)));
        assert!(matches!(next, Next::Switch { gave_up: true, .. }));

        // The account to go back to filling again ends the wait, and the
        // next wait starts over.
        assert!(matches!(pending.next(busy), Next::Wait { .. }));
        busy.back_to = None;
        assert_eq!(pending.next(busy), Next::Nothing);
        busy.back_to = Some(first);
        busy.now = at(LATER);
        assert_eq!(
            pending.next(busy),
            Next::Wait {
                to: first,
                until: at(LATER) + WAIT_FOR_TURNS,
            }
        );

        // A limit owed goes first, at once.
        pending.limit_hit(["run-1"]);
        let next = pending.next(busy);
        assert_eq!(switched_to(&next), Some(("b", false)));

        // The user switched by hand: nothing is owed.
        pending.limit_hit(["run-1"]);
        pending.clear();
        assert_eq!(
            pending.next(situation(&accounts, None, false)),
            Next::Nothing
        );
    }
}
