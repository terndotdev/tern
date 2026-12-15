//! Which Claude account tern switches to, and when. The user keeps the
//! accounts in an order and picks one of two modes. "In order", the
//! default, switches when the account in use hits its limit, to the first
//! account in their order that has room. "Smart" picks the account with the
//! most room for its plan, and moves on from the account in use before the
//! CLI warns about its limit, at a threshold that follows how fast it burns
//! ([`ahead`], with the thresholds in `crate::claude_warning`). In either
//! mode tern can also go back up the order: once an account above the one
//! in use, which tern saw at its limit, has room again, it switches to the
//! highest such account.
//!
//! A switch away from a limit happens at once, since the turns running on
//! that account fail anyway. Going back up the order, and moving on ahead
//! of the warning, wait until no Claude turn runs on a server on this Mac,
//! so a turn does not change accounts between its requests, but only for
//! [`WAIT_FOR_TURNS`]: agents that keep turns running all the time would
//! hold it back for good. A turn running through a switch carries on, on
//! the new account from its next request. A switch the user makes happens
//! at once. Changing the order or the mode never switches by itself.
//!
//! Codex and Google accounts are provider instances of their own, which the
//! model picker chooses between, so none of this applies to them.

use crate::claude_accounts::{self as accounts, Account, COOLDOWN, Pick, RESUME_AFTER, plan_size};
use crate::claude_warning::{self as warning, Past};
use jiff::{SignedDuration, Timestamp};
use tern_protocol::shell::ThreadShell;

/// How tern chooses the account to switch to, and when it switches on its
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// At the limit, to the first account in the user's order that has
    /// room.
    #[default]
    InOrder,
    /// To the account with the most room for its plan, and before the
    /// warning as well as at the limit.
    Smart,
}

impl Mode {
    pub const ALL: [Mode; 2] = [Mode::InOrder, Mode::Smart];

    /// The value tern's settings store.
    pub fn key(self) -> &'static str {
        match self {
            Mode::InOrder => "inOrder",
            Mode::Smart => "smart",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.key() == key)
    }

    /// The mode for the two settings tern kept before it had modes:
    /// `claudeSwitchWhen` and `claudeSwitchStrategy`, with whether
    /// automatic switching was on. Moving on before the warning, the old
    /// default, is what "smart" does, so a user who switched automatically
    /// that way keeps it. Anyone else gets the new default, since tern
    /// wrote the old defaults for everyone who saved a setting.
    pub fn from_legacy(when: Option<&str>, auto_switch: bool) -> Self {
        match when {
            Some("beforeWarning") if auto_switch => Mode::Smart,
            _ => Mode::InOrder,
        }
    }

    /// The two old settings this mode stands for, kept beside it so an
    /// older tern reading the same settings does the same: `claudeSwitchWhen`
    /// and `claudeSwitchStrategy`.
    pub fn legacy(self) -> (&'static str, &'static str) {
        match self {
            Mode::InOrder => ("atLimit", "inOrder"),
            Mode::Smart => ("beforeWarning", "mostRoom"),
        }
    }
}

/// Why tern switches on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The account in use is at its limit.
    Limit,
    /// A higher account's limit reset.
    Back,
    /// The account in use reached its threshold before the warning.
    Ahead,
}

/// How long after the user picks an account tern leaves it be before the
/// warning. A limit still switches.
pub const HAND_PICKED: SignedDuration = SignedDuration::from_hours(1);

/// Whether the account the user picked at `picked` is still theirs at `now`,
/// so tern does not move on from it before the warning.
pub fn hand_picked(picked: Option<Timestamp>, now: Timestamp) -> bool {
    picked.is_some_and(|picked| now.duration_since(picked) < HAND_PICKED)
}

/// Where the account in use stands before the warning.
#[derive(Debug, Clone, PartialEq)]
pub enum Ahead<'a> {
    /// It is below its thresholds, or tern does not know it.
    Below,
    /// It reached a threshold as `past` says: move on to `to`.
    To { to: &'a Account, past: Past },
    /// It reached a threshold, and every other account is past one too, at
    /// its limit, or would not outlast it, so tern stays and
    /// leaves it to the limit.
    Stuck(Past),
}

/// How much more than the account in use another must hold for tern to move
/// on to it before the warning, in Pro plans: what rebuilding the prompt
/// cache on it uses (up to 0.08 in the simulation), and the part of a point
/// the readings, in whole points, leave out.
const SWITCH_COST: f64 = 0.13;

/// Whether moving on from `from` to `to` at `now` puts the next limit off
/// rather than bringing it closer: `to` holds more than `from` still does,
/// by [`SWITCH_COST`], and its plan is no smaller. A smaller plan passes the
/// first test only once `from` is nearly used up, when moving on saves
/// little and costs another switch to come back for the rest, so the limit
/// switches to it instead. With its limits unseen, `to` counts as unused.
fn outlasts(to: &Account, from: &Account, now: Timestamp) -> bool {
    let size = |account: &Account| plan_size(account.plan.as_deref());
    let room = |account: &Account| account.room(now).unwrap_or_else(|| size(account));
    size(to) >= size(from) && room(to) > room(from) + SWITCH_COST
}

/// Where `active` stands at `now` before the warning, and the account to
/// move on to among `accounts`, in the user's order: of the others with
/// room that are below their thresholds and would outlast it, so moving on
/// does not bring a limit sooner, one whose weekly use runs well ahead of
/// its week goes last, one whose 5-hour window resets soon goes first, so
/// its room is not lost, and then the one with the most room for its plan,
/// with ties to the first in the user's order. Only "smart" moves on before
/// the warning.
pub fn ahead<'a>(accounts: &'a [Account], active: Option<&str>, now: Timestamp) -> Ahead<'a> {
    let Some((in_use, past)) = active
        .and_then(|id| accounts.iter().find(|account| account.id == id))
        .and_then(|account| Some((account, warning::past(account, now)?)))
    else {
        return Ahead::Below;
    };
    let rank = |account: &Account| {
        let room = match account.room(now) {
            Some(room) => (false, -room),
            None => (true, 0.),
        };
        (
            warning::ahead_of_pace(account, now),
            !warning::resets_soon(account, now),
            room,
        )
    };
    let best = accounts
        .iter()
        .filter(|account| {
            Some(account.id.as_str()) != active
                && account.has_room(now)
                && warning::past(account, now).is_none()
                && outlasts(account, in_use, now)
        })
        // The first of equals wins, so ties go to the user's order.
        .min_by(|a, b| {
            let (a, b) = (rank(a), rank(b));
            (a.0, a.1, a.2.0)
                .cmp(&(b.0, b.1, b.2.0))
                .then(a.2.1.total_cmp(&b.2.1))
        });
    match best {
        Some(to) => Ahead::To { to, past },
        None => Ahead::Stuck(past),
    }
}

/// The account to switch to from `active` at `now`, chosen by `mode` among
/// `accounts`, which are in the user's order. An account whose limits tern
/// has not seen counts as having room.
pub fn pick<'a>(
    accounts: &'a [Account],
    active: Option<&str>,
    now: Timestamp,
    mode: Mode,
) -> Pick<'a> {
    match mode {
        Mode::Smart => accounts::pick(accounts, active, now),
        Mode::InOrder => {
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
    }
}

/// The accounts other than `active`, as a switch menu lists them: the one
/// [`pick`] chooses first, then the rest in the user's order.
pub fn others<'a>(
    accounts: &'a [Account],
    active: Option<&str>,
    now: Timestamp,
    mode: Mode,
) -> Vec<&'a Account> {
    let mut others: Vec<&Account> = accounts
        .iter()
        .filter(|account| Some(account.id.as_str()) != active)
        .collect();
    if let Pick::Switch(best) = pick(accounts, active, now, mode)
        && let Some(at) = others.iter().position(|account| account.id == best.id)
    {
        let best = others.remove(at);
        others.insert(0, best);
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
    /// at its limit, that has room again and that is `eligible`. Before the
    /// warning only an account below its thresholds is, so tern does not go
    /// back to one only to move on from it at once; it stays one to go back
    /// to until it is.
    pub fn observe<'a>(
        &mut self,
        accounts: &'a [Account],
        active: Option<&str>,
        now: Timestamp,
        eligible: impl Fn(&Account) -> bool,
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
            .find(|account| {
                account.has_room(now) && self.armed.contains(&account.id) && eligible(account)
            })
    }

    /// The highest account above `active` that tern would go back to but
    /// for `eligible`, as the switch log says it.
    pub fn held_back<'a>(
        &self,
        accounts: &'a [Account],
        active: Option<&str>,
        now: Timestamp,
        eligible: impl Fn(&Account) -> bool,
    ) -> Option<&'a Account> {
        let place = accounts
            .iter()
            .position(|account| Some(account.id.as_str()) == active);
        accounts[..place.unwrap_or(accounts.len())]
            .iter()
            .find(|account| {
                account.has_room(now) && self.armed.contains(&account.id) && !eligible(account)
            })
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
    pub mode: Mode,
    /// The higher account to go back to, when the setting is on and
    /// [`ReturnToHigher::observe`] names it.
    pub back_to: Option<&'a Account>,
    /// The account to move on to before the warning, when the setting says
    /// to and [`ahead`] names it.
    pub ahead: Option<&'a Account>,
    /// Whether a Claude turn runs on a server on this Mac ([`turn_running`]),
    /// which holds going back up the order and moving on before the warning.
    pub turn_running: bool,
}

/// What to do now.
#[derive(Debug, PartialEq)]
pub enum Next<'a, R> {
    Nothing,
    /// Going back, or moving on, to `to` waits for the turns under way to
    /// end, or for `until`, when it switches anyway.
    Wait {
        to: &'a Account,
        until: Timestamp,
        reason: Reason,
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
    /// Since when going back up the order, or moving on before the
    /// warning, waits for the turns under way.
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
    /// back to a higher account, or move on before the warning, once no
    /// Claude turn runs, or after [`WAIT_FOR_TURNS`]. Going back wins over
    /// moving on, since the account it goes back to is below its thresholds
    /// too. When every account is at its limit, it waits for
    /// the first to reset, by the mode when several do at once, and
    /// resumes the stopped runs on it: after a switch, or at once when it
    /// is the account in use.
    pub fn next<'a>(&mut self, now: Situation<'a>) -> Next<'a, R> {
        let since = match (self.limited, self.waiting) {
            // A new limit: the account in use is at it now.
            (true, _) => now.now,
            (false, Some(waiting)) => waiting.since,
            (false, None) => {
                let target = (now.back_to.map(|to| (to, Reason::Back)))
                    .or(now.ahead.map(|to| (to, Reason::Ahead)));
                let Some((to, reason)) = target else {
                    self.held = None;
                    return Next::Nothing;
                };
                let until = *self.held.get_or_insert(now.now) + WAIT_FOR_TURNS;
                if now.turn_running && now.now < until {
                    return Next::Wait { to, until, reason };
                }
                self.held = None;
                return Next::Switch {
                    to,
                    resume: Vec::new(),
                    reason,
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
        match pick(now.accounts, from, at, now.mode) {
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
    use crate::claude_accounts::{KnownLimits, KnownWindow};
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
                        burn: None,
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
    fn smart_picks_the_most_room_and_in_order_the_first_with_room() {
        let accounts = [
            account("a", &[]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[(60., None)]),
            account("d", &[(20., None)]),
        ];
        let now = at(NOW);
        // Known room first, the least used of it.
        assert_eq!(
            picked(pick(&accounts, Some("d"), now, Mode::Smart)),
            Some("c")
        );
        assert_eq!(
            picked(pick(&accounts, Some("a"), now, Mode::Smart)),
            Some("d")
        );
        // In order: the first with room, unknown limits counting as room.
        assert_eq!(
            picked(pick(&accounts, Some("d"), now, Mode::InOrder)),
            Some("a")
        );
        // The full one is passed over, and the active one is never picked.
        assert_eq!(
            picked(pick(&accounts, Some("a"), now, Mode::InOrder)),
            Some("c")
        );
    }

    #[test]
    fn smart_weighs_the_room_by_the_plan() {
        let now = at(NOW);
        let plan = |id, used, plan: Option<&str>| Account {
            plan: plan.map(str::to_owned),
            ..account(id, &[(used, None)])
        };
        // Pro with 80 points left holds less than Max 5x with 30.
        let accounts = [
            plan("pro", 20., Some("pro")),
            plan("max", 70., Some("default_claude_max_5x")),
            plan("active", 100., None),
        ];
        assert_eq!(
            picked(pick(&accounts, Some("active"), now, Mode::Smart)),
            Some("max")
        );
        // Max 20x at 90% still holds more than Ultra at 85%.
        let accounts = [
            plan("ultra", 85., Some("ultra")),
            plan("max", 90., Some("default_claude_max_20x")),
            plan("active", 100., None),
        ];
        assert_eq!(
            picked(pick(&accounts, Some("active"), now, Mode::Smart)),
            Some("max")
        );
        // In order still takes the first with room.
        assert_eq!(
            picked(pick(&accounts, Some("active"), now, Mode::InOrder)),
            Some("ultra")
        );
    }

    #[test]
    fn the_old_settings_become_a_mode() {
        // Moving on before the warning with automatic switching on: smart.
        assert_eq!(Mode::from_legacy(Some("beforeWarning"), true), Mode::Smart);
        // The old defaults, written whether or not the user switched
        // automatically, take the new default.
        assert_eq!(
            Mode::from_legacy(Some("beforeWarning"), false),
            Mode::InOrder
        );
        assert_eq!(Mode::from_legacy(Some("atLimit"), true), Mode::InOrder);
        assert_eq!(Mode::from_legacy(None, true), Mode::InOrder);
        assert_eq!(Mode::default(), Mode::InOrder);
        // Each mode keeps the old settings that do the same, which read
        // back as the mode.
        for mode in Mode::ALL {
            let (when, _) = mode.legacy();
            assert_eq!(Mode::from_legacy(Some(when), true), mode);
            assert_eq!(Mode::from_key(mode.key()), Some(mode));
        }
    }

    #[test]
    fn ties_go_to_the_first_in_the_users_order() {
        let mut accounts = [account("a", &[(30., None)]), account("b", &[(30., None)])];
        let now = at(NOW);
        assert_eq!(picked(pick(&accounts, None, now, Mode::Smart)), Some("a"));
        assert!(move_account(&mut accounts, "b", 0));
        assert_eq!(picked(pick(&accounts, None, now, Mode::Smart)), Some("b"));
    }

    #[test]
    fn in_order_says_when_every_other_account_is_full() {
        let accounts = [
            account("a", &[(10., None)]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[(100., Some("2026-12-01T12:30:00Z"))]),
        ];
        let now = at(NOW);
        assert_eq!(
            pick(&accounts, Some("a"), now, Mode::InOrder),
            Pick::AllLimited(Some(at("2026-12-01T12:30:00Z")))
        );
        assert_eq!(
            pick(&accounts[..1], Some("a"), now, Mode::InOrder),
            Pick::NoOther
        );
        // A window that has reset counts as empty.
        let reset = [account("a", &[]), account("b", &[(100., Some(BEFORE))])];
        assert_eq!(
            picked(pick(&reset, Some("a"), now, Mode::InOrder)),
            Some("b")
        );
    }

    #[test]
    fn the_menu_lists_the_pick_first_then_the_users_order() {
        let accounts = [
            account("a", &[(90., None)]),
            account("b", &[(100., Some(LATER))]),
            account("c", &[(10., None)]),
            account("d", &[]),
        ];
        let now = at(NOW);
        let listed = |mode| {
            others(&accounts, Some("d"), now, mode)
                .into_iter()
                .map(|account| account.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(Mode::Smart), ["c", "a", "b"]);
        assert_eq!(listed(Mode::InOrder), ["a", "b", "c"]);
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
        assert_eq!(back.observe(&full, Some("b"), at(NOW), |_| true), None);
        // Reset: back to it.
        let back_to = back.observe(&full, Some("b"), at("2026-12-01T13:00:01Z"), |_| true);
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("a"));
        // Signed out: nothing to go back from.
        assert_eq!(
            back.observe(&full, None, at("2026-12-01T13:00:01Z"), |_| true),
            None
        );
        // Once on it again, tern no longer goes back to it.
        let fresh = [account("a", &[(5., None)]), account("b", &[])];
        assert_eq!(back.observe(&fresh, Some("a"), at(LATER), |_| true), None);
        assert_eq!(back.observe(&fresh, Some("b"), at(LATER), |_| true), None);
    }

    #[test]
    fn leaving_an_account_with_room_is_not_undone() {
        let accounts = [account("a", &[(40., None)]), account("b", &[])];
        let mut back = ReturnToHigher::loaded(&accounts);
        assert_eq!(back.observe(&accounts, Some("b"), at(NOW), |_| true), None);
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
        let back_to = back.observe(&accounts, Some("b"), at(NOW), |_| true);
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("a"));
    }

    #[test]
    fn changing_the_order_never_switches() {
        let mut accounts = [account("a", &[]), account("b", &[(100., Some(BEFORE))])];
        let mut back = ReturnToHigher::loaded(&accounts);
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW), |_| true), None);
        // b was full and has reset: moving it to the top does not go to it.
        move_account(&mut accounts, "b", 0);
        back.reordered(&accounts, at(NOW));
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW), |_| true), None);
        // A first account still full is gone back to once it resets.
        let mut accounts = [account("a", &[]), account("b", &[(100., Some(LATER))])];
        move_account(&mut accounts, "b", 0);
        back.reordered(&accounts, at(NOW));
        assert_eq!(back.observe(&accounts, Some("a"), at(NOW), |_| true), None);
        let back_to = back.observe(&accounts, Some("a"), at("2026-12-01T13:00:01Z"), |_| true);
        assert_eq!(back_to.map(|a| a.id.as_str()), Some("b"));
    }

    fn back_to<'a>(
        back: &mut ReturnToHigher,
        accounts: &'a [Account],
        active: &str,
        now: &str,
    ) -> Option<&'a str> {
        back.observe(accounts, Some(active), at(now), |_| true)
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
            mode: Mode::InOrder,
            back_to,
            ahead: None,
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

    fn at_time<'a>(accounts: &'a [Account], now: &str, mode: Mode) -> Situation<'a> {
        Situation {
            now: at(now),
            mode,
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
            pending.next(at_time(&accounts, "2026-12-01T12:10:00Z", Mode::InOrder)),
            Next::AllLimited(wake(LATER))
        );
        // Not right at the reset, but a little after it.
        assert_eq!(
            pending.next(at_time(&accounts, LATER, Mode::InOrder)),
            Next::AllLimited(wake(LATER))
        );
        let next = pending.next(at_time(&accounts, "2026-12-01T13:00:30Z", Mode::InOrder));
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
        let mut busy = at_time(&accounts, "2026-12-01T12:31:00Z", Mode::InOrder);
        busy.turn_running = true;
        assert_eq!(pending.next(busy), Next::Resume(vec!["run-1"]));
        assert_eq!(pending.next(busy), Next::Nothing);
    }

    #[test]
    fn several_accounts_resetting_at_once_go_by_the_mode_and_the_order() {
        let reset = "2026-12-01T12:30:00Z";
        let accounts = [
            account("c", &[(100., Some(reset))]),
            account("a", &[(100., Some(reset))]),
            account("b", &[(100., Some(reset))]),
        ];
        let after = "2026-12-01T12:31:00Z";
        for mode in Mode::ALL {
            let mut pending = Pending::default();
            pending.limit_hit(["run-1"]);
            pending.next(at_time(&accounts, NOW, mode));
            let next = pending.next(at_time(&accounts, after, mode));
            assert_eq!(switched_to(&next), Some(("c", false)), "{mode:?}");
        }
        // The account in use first in the order: no switch.
        let mut accounts = accounts;
        move_account(&mut accounts, "a", 0);
        let mut pending = Pending::default();
        pending.limit_hit(["run-1"]);
        pending.next(at_time(&accounts, NOW, Mode::InOrder));
        assert_eq!(
            pending.next(at_time(&accounts, after, Mode::InOrder)),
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
            pending.next(at_time(&accounts, "2026-12-01T12:20:00Z", Mode::InOrder)),
            Next::AllLimited(wake(LATER))
        );
        // Limits read since say it has room.
        accounts[0].limits.as_mut().unwrap().checked_at = "2026-12-01T12:15:00Z".to_owned();
        accounts[0].limits.as_mut().unwrap().windows[0].used_percent = 3.;
        assert_eq!(
            pending.next(at_time(&accounts, "2026-12-01T12:20:00Z", Mode::InOrder)),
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
        let next = pending.next(at_time(&accounts, "2026-12-01T12:05:00Z", Mode::InOrder));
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
            pending.next(at_time(&accounts, "2026-12-01T13:01:00Z", Mode::InOrder)),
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
            Next::Wait {
                to: first,
                until,
                reason: Reason::Back
            }
        );
        let next = pending.next(situation(&accounts, Some(first), false));
        assert_eq!(switched_to(&next), Some(("b", true)));
        assert!(matches!(next, Next::Switch { gave_up: false, .. }));

        // A wait that runs past the cap switches anyway.
        let mut busy = situation(&accounts, Some(first), true);
        assert_eq!(
            pending.next(busy),
            Next::Wait {
                to: first,
                until,
                reason: Reason::Back
            }
        );
        busy.now = at("2026-12-01T12:09:59Z");
        assert_eq!(
            pending.next(busy),
            Next::Wait {
                to: first,
                until,
                reason: Reason::Back
            }
        );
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
                reason: Reason::Back,
            }
        );

        // A limit owed goes first, at once, by the mode.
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

    /// An account with a 5-hour window `(used, minutes left)` and a weekly
    /// one `(used, hours left)` at [`NOW`].
    fn timed(id: &str, session: (f64, i64), weekly: (f64, i64)) -> Account {
        let now = at(NOW);
        let window = |kind: &str, used: f64, left: SignedDuration| KnownWindow {
            id: kind.to_owned(),
            kind: kind.to_owned(),
            label: kind.to_owned(),
            used_percent: used,
            resets_at: Some((now + left).to_string()),
            burn: None,
            checked_at: None,
        };
        Account {
            limits: Some(KnownLimits {
                checked_at: NOW.to_owned(),
                windows: vec![
                    window("session", session.0, SignedDuration::from_mins(session.1)),
                    window("weekly", weekly.0, SignedDuration::from_hours(weekly.1)),
                ],
            }),
            ..account(id, &[])
        }
    }

    fn moved_to<'a>(ahead: &Ahead<'a>) -> Option<&'a str> {
        match ahead {
            Ahead::To { to, .. } => Some(to.id.as_str()),
            _ => None,
        }
    }

    #[test]
    fn before_the_warning_tern_moves_on_at_the_threshold() {
        let now = at(NOW);
        let below = [
            timed("a", (79., 120), (20., 100)),
            timed("b", (0., 240), (0., 100)),
        ];
        assert_eq!(ahead(&below, Some("a"), now), Ahead::Below);
        let at_it = [
            timed("a", (82., 120), (20., 100)),
            timed("b", (0., 240), (0., 100)),
        ];
        assert_eq!(moved_to(&ahead(&at_it, Some("a"), now)), Some("b"));
        // An account tern does not keep, or no account, is left alone.
        assert_eq!(ahead(&at_it, Some("x"), now), Ahead::Below);
        assert_eq!(ahead(&at_it, None, now), Ahead::Below);
    }

    #[test]
    fn moving_on_takes_a_soon_reset_first_and_a_fast_week_last() {
        let now = at(NOW);
        // About a fifth of the week gone (134 of 168 hours left).
        let a = timed("a", (85., 120), (10., 134));
        let b = timed("b", (38., 240), (30., 134));
        // Its 5-hour window resets within the hour.
        let c = timed("c", (50., 60), (25., 134));
        // Its week runs about 15 points ahead, though it has the most room.
        let d = timed("d", (5., 240), (35., 134));
        let accounts = [a.clone(), b.clone(), c.clone(), d.clone()];
        assert_eq!(moved_to(&ahead(&accounts, Some("a"), now)), Some("c"));
        // With no soon reset, the most room for the plan chooses, and the
        // fast week goes last even when it is the first in the user's order.
        let c = timed("c", (50., 240), (25., 134));
        let accounts = [a, d, b, c];
        assert_eq!(moved_to(&ahead(&accounts, Some("a"), now)), Some("b"));
    }

    #[test]
    fn moving_on_never_goes_to_an_account_that_holds_less() {
        let now = at(NOW);
        let on = |plan: &str, account: Account| Account {
            plan: Some(plan.to_owned()),
            ..account
        };
        let max = |id, used| on("default_claude_max_5x", timed(id, (used, 120), (20., 100)));
        let pro = |id, used| on("pro", timed(id, (used, 240), (0., 100)));
        let moved =
            |accounts: &[Account]| moved_to(&ahead(accounts, Some("a"), now)).map(str::to_owned);
        // An unused Pro holds less than Max 5x at its threshold, and is not
        // worth a switch there and back once Max holds less either.
        for used in [81., 85., 90., 99.] {
            let accounts = [max("a", used), pro("b", 0.)];
            assert!(matches!(ahead(&accounts, Some("a"), now), Ahead::Stuck(_)));
        }
        // At the limit it is the one to go to.
        let full = [max("a", 100.), pro("b", 0.)];
        assert_eq!(picked(pick(&full, Some("a"), now, Mode::Smart)), Some("b"));
        // Another Max 5x is, past the Pro above it.
        let accounts = [max("a", 85.), pro("b", 0.), max("c", 50.)];
        assert_eq!(moved(&accounts).as_deref(), Some("c"));
        // From Pro to Max 5x as before.
        let accounts = [pro("a", 85.), max("b", 50.)];
        assert_eq!(moved(&accounts).as_deref(), Some("b"));
        // On the same plan, one with hardly more room is not worth it, even
        // when it resets soon.
        let soon = |used| on("pro", timed("b", (used, 60), (0., 100)));
        assert_eq!(moved(&[pro("a", 80.), soon(68.)]), None);
        assert_eq!(moved(&[pro("a", 82.), soon(68.)]).as_deref(), Some("b"));
        // One whose limits tern has not seen counts as unused.
        let unseen = |plan| on(plan, account("b", &[]));
        assert_eq!(moved(&[pro("a", 85.), unseen("pro")]).as_deref(), Some("b"));
        assert_eq!(moved(&[max("a", 85.), unseen("pro")]), None);
    }

    #[test]
    fn late_in_the_week_past_the_threshold_only_the_limit_switches() {
        let now = at(NOW);
        // A day left: every account is past the weekly threshold, 61% where
        // the week was seen to warn, less the least margin.
        let accounts = [
            timed("a", (10., 240), (60., 24)),
            timed("b", (10., 240), (58., 24)),
            timed("c", (10., 240), (70., 24)),
        ];
        let Ahead::Stuck(past) = ahead(&accounts, Some("a"), now) else {
            panic!("every other account is past its threshold");
        };
        assert_eq!((past.kind, past.threshold), ("weekly", 56.));
        // So nothing is owed until the limit, which switches as ever.
        let mut pending: Pending<&str> = Pending::default();
        let mut situation = Situation {
            mode: Mode::Smart,
            ..situation(&accounts, None, false)
        };
        assert_eq!(pending.next(situation), Next::Nothing);
        let limited = [
            timed("a", (100., 240), (60., 24)),
            accounts[1].clone(),
            accounts[2].clone(),
        ];
        situation.accounts = &limited;
        pending.limit_hit(["run-1"]);
        let next = pending.next(situation);
        assert!(matches!(
            next,
            Next::Switch { to, reason: Reason::Limit, .. } if to.id == "b"
        ));
    }

    #[test]
    fn moving_on_waits_for_turns_and_going_back_wins() {
        let accounts = [account("a", &[]), account("b", &[]), account("c", &[])];
        let (b, c) = (&accounts[1], &accounts[2]);
        let mut pending: Pending<&str> = Pending::default();
        let mut busy = Situation {
            ahead: Some(c),
            ..situation(&accounts, None, true)
        };
        let until = at(NOW) + WAIT_FOR_TURNS;
        assert_eq!(
            pending.next(busy),
            Next::Wait {
                to: c,
                until,
                reason: Reason::Ahead
            }
        );
        busy.now = until;
        assert!(matches!(
            pending.next(busy),
            Next::Switch { to, reason: Reason::Ahead, gave_up: true, .. } if to.id == "c"
        ));
        busy.back_to = Some(b);
        busy.turn_running = false;
        assert!(matches!(
            pending.next(busy),
            Next::Switch { to, reason: Reason::Back, .. } if to.id == "b"
        ));
    }

    #[test]
    fn a_hand_picked_account_is_left_be_for_an_hour() {
        let picked = at(NOW);
        assert!(hand_picked(Some(picked), at("2026-12-01T12:59:59Z")));
        assert!(!hand_picked(Some(picked), at("2026-12-01T13:00:00Z")));
        assert!(!hand_picked(None, picked));
    }

    /// One look with going back on, before the warning: the account tern
    /// switches to, if any, as the app decides it.
    fn look(
        back: &mut ReturnToHigher,
        pending: &mut Pending<&'static str>,
        accounts: &[Account],
        active: &str,
        now: Timestamp,
    ) -> Option<String> {
        let below = |account: &Account| warning::past(account, now).is_none();
        let back_to = back.observe(accounts, Some(active), now, below);
        let ahead = match ahead(accounts, Some(active), now) {
            Ahead::To { to, .. } => Some(to),
            _ => None,
        };
        match pending.next(Situation {
            accounts,
            active: Some(active),
            now,
            mode: Mode::Smart,
            back_to,
            ahead,
            turn_running: false,
        }) {
            Next::Switch { to, .. } => Some(to.id.clone()),
            _ => None,
        }
    }

    #[test]
    fn moving_on_and_going_back_do_not_ping_pong() {
        let now = at(NOW);
        let (mut back, mut pending) = (ReturnToHigher::default(), Pending::default());
        // a, the first, reaches its threshold: tern moves on to b.
        let accounts = [
            timed("a", (85., 120), (20., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        assert_eq!(
            look(&mut back, &mut pending, &accounts, "a", now).as_deref(),
            Some("b")
        );
        // On b, a was never at its limit, so tern stays, even once a's
        // window resets.
        assert_eq!(look(&mut back, &mut pending, &accounts, "b", now), None);
        let reset = [
            timed("a", (0., 300), (20., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        assert_eq!(look(&mut back, &mut pending, &reset, "b", now), None);

        // a hits its limit, and tern goes to b at the limit.
        let (mut back, mut pending) = (ReturnToHigher::default(), Pending::default());
        let full = [
            timed("a", (100., 120), (60., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        pending.limit_hit(["run-1"]);
        assert_eq!(
            look(&mut back, &mut pending, &full, "a", now).as_deref(),
            Some("b")
        );
        // Its 5-hour window resets, but its week is past the threshold:
        // going back would only move on again, so tern stays.
        let past_week = [
            timed("a", (0., 300), (60., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        assert_eq!(look(&mut back, &mut pending, &past_week, "b", now), None);
        let below = |account: &Account| warning::past(account, now).is_none();
        assert_eq!(
            back.held_back(&past_week, Some("b"), now, below)
                .map(|a| a.id.as_str()),
            Some("a")
        );
        // Once a is below its thresholds again, tern goes back, and stays.
        let room = [
            timed("a", (0., 300), (30., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        assert_eq!(
            look(&mut back, &mut pending, &room, "b", now).as_deref(),
            Some("a")
        );
        assert_eq!(look(&mut back, &mut pending, &room, "a", now), None);
        // a reaching its threshold moves on to b, and nothing brings tern
        // back to a.
        let warm = [
            timed("a", (82., 120), (30., 100)),
            timed("b", (10., 240), (10., 100)),
        ];
        assert_eq!(
            look(&mut back, &mut pending, &warm, "a", now).as_deref(),
            Some("b")
        );
        assert_eq!(look(&mut back, &mut pending, &warm, "b", now), None);
        assert_eq!(look(&mut back, &mut pending, &room, "b", now), None);
    }
}
