//! What tern remembers between the moments it looks at the Claude accounts,
//! and what it does at each: the switch it owes, the runs that wait for it
//! or stop just after it, what holds it back, and what the switch log says.
//! Which account and when is decided in `crate::claude_switch`; the
//! workspace asks the servers, tells the user and writes the log.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use tern_protocol::ids::{RunId, ThreadId};
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ThreadShell;
use tern_protocol::usage_limits::UsageLimits;

use crate::claude_accounts::{Account, Accounts, AutoSwitch, LimitedRuns, at_limit};
use crate::claude_homes::Homes;
use crate::claude_switch::{
    self as switching, Ahead, Mode, Next, Pending, Reason, ReturnToHigher, Situation,
};
use crate::claude_warning::{self as warning, Past};

/// A run of a thread, with the server it is on, as the app names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Run {
    pub server: String,
    pub thread: ThreadId,
    pub run: RunId,
}

/// The runs on the servers on this Mac that a switch reaches.
#[derive(Debug, Default, PartialEq)]
pub struct Reached {
    /// Those under way, which finish on the account left.
    pub running: HashSet<Run>,
    /// Those a usage limit holds, also when automatic switching is off.
    pub stopped: Vec<Run>,
}

impl Reached {
    /// Adds the runs of `threads`, those of `server`, on an instance a
    /// switch moves. They can arrive before its `config`, which says that,
    /// and then none is added.
    pub fn add(
        &mut self,
        homes: &Homes,
        server: &str,
        threads: &[ThreadShell],
        config: Option<&ServerConfig>,
    ) {
        for thread in threads.iter().filter(|thread| homes.moves(thread, config)) {
            let run = |run: &RunId| Run {
                server: server.to_owned(),
                thread: thread.id.clone(),
                run: run.clone(),
            };
            if let Some(stopped) = LimitedRuns::stopped_run(thread) {
                self.stopped.push(run(stopped));
            } else if switching::turn_running([thread], |_| true)
                && let Some(running) = &thread.latest_run_id
            {
                self.running.insert(run(running));
            }
        }
    }
}

/// Why tern switches accounts, which says what the notice tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The user picked the account.
    Hand,
    /// The account choice or rollback at the end of the add-account flow.
    AfterAdding,
    /// The account in use hit its limit.
    Limit,
    /// A higher account's limit reset.
    Back,
    /// The account in use reached its threshold before the warning.
    Ahead,
}

impl From<Reason> for Why {
    fn from(reason: Reason) -> Self {
        match reason {
            Reason::Limit => Why::Limit,
            Reason::Back => Why::Back,
            Reason::Ahead => Why::Ahead,
        }
    }
}

/// What the user set for automatic switching.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub on: bool,
    pub mode: Mode,
    pub return_to_higher: bool,
}

/// Going back up the order, or moving on before the warning, waiting for
/// the Claude turns running.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// The account it switches to.
    pub to: String,
    /// When it switches anyway.
    pub until: Timestamp,
    pub reason: Reason,
}

/// The switch that may still have turns stopping on the account it left.
#[derive(Debug)]
struct LeftLimit {
    at: Timestamp,
    /// For a manual switch, only runs already under way can stop on the old
    /// account. An automatic switch already knows the old account was at its
    /// limit.
    manual_running: Option<HashSet<Run>>,
}

/// Where a limit was seen, and what of tern's own is on its way then.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    /// Whether automatic switching is on.
    pub automatic: bool,
    /// Whether the server is on this Mac.
    pub local: bool,
    /// Whether an account step is under way.
    pub busy: bool,
    /// Whether the accounts have been read.
    pub read: bool,
}

/// What to do about runs a limit stopped, but for the switch tern then owes.
#[derive(Debug, Default, PartialEq)]
pub struct Stopped {
    /// Those to resume at once: they stopped on an account left before.
    pub resume: Vec<Run>,
    /// Those that stopped just after a switch, to resume a little later.
    pub late: Option<Late>,
    /// What the switch log says of them.
    pub log: Vec<String>,
}

/// Runs to resume at `at`, if the switch made at `switched` is still the
/// last one then ([`AutoSwitching::resumes_late`]).
#[derive(Debug, PartialEq)]
pub struct Late {
    pub runs: Vec<Run>,
    pub switched: Timestamp,
    pub at: Timestamp,
}

/// What tern knows as it looks at the accounts.
#[derive(Debug, Clone, Copy)]
pub struct Look<'a> {
    /// The accounts, once read.
    pub accounts: Option<&'a Accounts>,
    /// The account in use.
    pub active: Option<&'a str>,
    /// Whether another account step is under way, or the sign-in watch has
    /// not looked yet, so the account in use is not known. Nothing switches
    /// then.
    pub unsettled: bool,
    pub rules: Rules,
    /// The Claude turns running on a server on this Mac, as the log says
    /// them, which hold going back and moving on.
    pub holding: Option<&'a str>,
    pub now: Timestamp,
}

/// What [`AutoSwitching::decide`] says to do.
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    /// Switch to the account, then resume the runs.
    Switch {
        to: String,
        resume: Vec<Run>,
        reason: Reason,
    },
    /// Resume the runs on the account in use, which reset first.
    Resume(Vec<Run>),
    /// Tell the user that every account is at its limit, with when tern
    /// looks again. Said once for the same time.
    TellAllLimited(Option<Timestamp>),
}

/// A step, with the lines the switch log gets for it.
#[derive(Debug, PartialEq)]
pub struct Decision {
    pub step: Step,
    pub log: Vec<String>,
}

/// What the accounts list shows of the switching, to tell when it changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    limited: bool,
    all_limited: Option<Option<Timestamp>>,
    held: Option<Held>,
}

/// The switching between accounts, by hand and on a limit by itself.
#[derive(Debug, Default)]
pub struct AutoSwitching {
    auto: AutoSwitch,
    /// An automatic switch owed, with the runs to resume after it.
    pending: Pending<Run>,
    held: Option<Held>,
    /// When the user last picked an account, by hand here or with the CLI,
    /// which tern does not move on from before the warning for an hour.
    hand_picked: Option<Timestamp>,
    left_limit: Option<LeftLimit>,
    /// The runs that were under way when Claude left an account, with that
    /// account: each finishes there, so a limit that stops one is not the
    /// account's in use, and the account's folder stays until it ends.
    left_running: HashMap<Run, String>,
    /// The last line of each kind the switch log holds, written again only
    /// when it changes.
    logged: HashMap<&'static str, String>,
    /// Going back up the order once a higher account's limit resets.
    back: ReturnToHigher,
    /// When tern last said it carries on with every account at its limit,
    /// so it says it once.
    told_all_limited: Option<Option<Timestamp>>,
    /// Since when every account was at its limit when tern last closed, as
    /// the accounts were saved, until the wait is taken back or over.
    restored: Option<Timestamp>,
}

/// Moving on before the warning, as the account in use stands.
#[derive(Default)]
struct MovingOn<'a> {
    to: Option<&'a Account>,
    /// The window past its threshold.
    past: Option<Past>,
    /// Why it stays, as a state the log writes once: without the use that
    /// keeps changing.
    state: Option<String>,
}

/// Which window reached its threshold, as a state the log writes once: the
/// threshold itself moves with the margin, so the switch says it instead.
fn reached(past: &Past) -> String {
    format!("its {} window reached its threshold", past.kind)
}

impl AutoSwitching {
    /// Starts from the accounts as tern saved them, before limits come in
    /// over the saved ones.
    pub fn loaded(&mut self, accounts: &Accounts) {
        let switchable = accounts.switchable();
        self.back = ReturnToHigher::loaded(&switchable);
        self.restored = switching::waiting_when_saved(&switchable);
    }

    /// Takes in a new order. The change itself never switches.
    pub fn reordered(&mut self, accounts: &Accounts, now: Timestamp) {
        self.back.reordered(&accounts.switchable(), now);
    }

    /// Whether every account is at its limit, with when tern looks again
    /// if an account says when it resets.
    pub fn all_limited(&self) -> Option<Option<Timestamp>> {
        self.pending.all_limited()
    }

    /// The switch that waits for the Claude turns running.
    pub fn held(&self) -> Option<&Held> {
        self.held.as_ref()
    }

    pub fn shown(&self) -> Shown {
        Shown {
            limited: self.pending.is_limited(),
            all_limited: self.pending.all_limited(),
            held: self.held.clone(),
        }
    }

    /// Whether limits checked at `checked_at` were read after the last
    /// switch, so they are those of the account in use.
    pub fn fresh(&self, checked_at: &str) -> bool {
        self.auto.fresh(checked_at)
    }

    /// Whether a look at the sign-in begun at `checked_at` came before the
    /// last switch, so it may name the account left.
    pub fn sign_in_is_stale(&self, checked_at: Timestamp) -> bool {
        self.left_limit
            .as_ref()
            .is_some_and(|switch| checked_at < switch.at)
    }

    /// Notes at `now` that Claude signed in to another account outside
    /// tern. Whatever tern owed was the account left's.
    pub fn switched_outside(&mut self, now: Timestamp) {
        self.auto.switched(now);
        self.hand_picked = Some(now);
        self.left_limit = None;
        self.settle();
    }

    /// Notes at `now` that tern switched, by `why`, away from `left`, while
    /// `running` ran there.
    pub fn switched(
        &mut self,
        why: Why,
        left: Option<&str>,
        running: HashSet<Run>,
        now: Timestamp,
    ) {
        self.auto.switched(now);
        if let Some(left) = left {
            for run in &running {
                // One running since an earlier switch is still there.
                self.left_running
                    .entry(run.clone())
                    .or_insert_with(|| left.to_owned());
            }
        }
        let manual = why == Why::Hand;
        self.left_limit = (manual || why == Why::Limit).then_some(LeftLimit {
            at: now,
            manual_running: manual.then_some(running),
        });
        self.hand_picked = matches!(why, Why::Hand | Why::AfterAdding).then_some(now);
        self.settle();
    }

    /// Drops what tern owed, which a switch settles.
    fn settle(&mut self) {
        self.told_all_limited = None;
        self.pending.clear();
        self.restored = None;
    }

    /// Whether tern was waiting for an account to reset when it closed.
    pub fn waited(&self) -> bool {
        self.restored.is_some()
    }

    /// Takes back the wait tern was in when it closed, with the runs a
    /// limit stopped then.
    pub fn restore(&mut self, stopped: impl IntoIterator<Item = Run>) {
        if let Some(since) = self.restored {
            self.pending.restore(since, stopped);
        }
    }

    /// The runs under way when Claude left account `id`, those not seen to
    /// stop on a limit since. One may have ended.
    pub fn left_on(&self, id: &str) -> impl Iterator<Item = &Run> {
        self.left_running
            .iter()
            .filter(move |(_, account)| *account == id)
            .map(|(run, _)| run)
    }

    /// Why tern may not owe a switch away from a limit `seen` at `now`, if
    /// it may: the setting is off, the server runs elsewhere, or something
    /// else is on its way.
    fn not_alone(&self, seen: Seen, now: Timestamp) -> Option<&'static str> {
        if !seen.automatic {
            Some("automatic switching is off")
        } else if !seen.local {
            Some("the server is not on this computer")
        } else if seen.busy {
            Some("another account step is under way")
        } else if !seen.read {
            Some("the accounts have not been read yet")
        } else if !self.auto.due(now) {
            Some("tern switched under a minute ago")
        } else {
            None
        }
    }

    /// Takes in `fresh`, limits of the account in use, and owes a switch
    /// when they are at a limit. Returns what the switch log says of it.
    pub fn limits_arrived(
        &mut self,
        fresh: &[UsageLimits],
        seen: Seen,
        now: Timestamp,
    ) -> Option<String> {
        let limited = fresh.iter().any(|limits| at_limit(limits, now));
        let held = limited.then(|| self.not_alone(seen, now)).flatten();
        if limited && held.is_none() {
            self.pending.limit_hit([]);
        }
        self.state(
            "limit",
            held.map(|why| format!("not switching away from Claude's limit: {why}")),
        )
    }

    /// Takes in `runs`, which a usage limit just stopped: owes a switch for
    /// them, or says which to resume without one.
    pub fn runs_stopped(&mut self, mut runs: Vec<Run>, seen: Seen, now: Timestamp) -> Stopped {
        let mut stopped = Stopped::default();
        let late = self.left_limit.as_mut().and_then(|switch| {
            if !seen.local || (!seen.automatic && switch.manual_running.is_none()) {
                return None;
            }
            let at = switching::late_stop_resume(Some(switch.at), now)?;
            if let Some(running) = &mut switch.manual_running {
                runs.retain(|run| running.remove(run));
            }
            Some((switch.at, at))
        });
        // A run that outlived a switch by more than the minute above
        // stopped on the account it started on: it carries on with the
        // one in use, and owes no switch.
        let (left, mut runs): (Vec<_>, Vec<_>) = runs
            .into_iter()
            .partition(|run| self.left_running.remove(run).is_some());
        if late.is_some() {
            runs.extend(left);
        } else if !left.is_empty() {
            stopped.log.push(format!(
                "{} Claude runs stopped on the limit of the account left; resuming them",
                left.len()
            ));
            stopped.resume = left;
        }
        if runs.is_empty() {
            return stopped;
        }
        match (self.not_alone(seen, now), late) {
            (None, _) => self.pending.limit_hit(runs),
            // A turn that ran on through the switch away from the limit.
            (Some(_), Some((switched, at))) => {
                stopped.log.push(format!(
                    "{} Claude runs stopped on the limit just after the switch; resuming them at {at}",
                    runs.len()
                ));
                stopped.late = Some(Late { runs, switched, at });
            }
            (Some(why), None) => stopped.log.push(format!(
                "not switching away from the limit that stopped {} Claude runs: {why}",
                runs.len()
            )),
        }
        stopped
    }

    /// Whether the runs that stopped just after the switch made at
    /// `switched` are still to resume, no other having been made since, and
    /// whether the user made that one.
    pub fn resumes_late(&self, switched: Timestamp) -> Option<bool> {
        self.left_limit
            .as_ref()
            .filter(|switch| switch.at == switched)
            .map(|switch| switch.manual_running.is_some())
    }

    /// The automatic switch tern owes, as `look` stands: away from a limit
    /// at once, by the user's mode, or back up to a higher account once its
    /// limit resets, or on from the account in use once it reaches its
    /// threshold before the warning, after the Claude turns running on a
    /// server on this Mac end or [`switching::WAIT_FOR_TURNS`] passes. When
    /// no account has room, the stopped runs wait for the soonest account to
    /// reset.
    pub fn decide(&mut self, look: Look<'_>) -> Decision {
        if !look.rules.on {
            self.pending.clear();
        }
        // Only an account signed in to a folder can be switched to.
        let switchable = look.accounts.map(Accounts::switchable).unwrap_or_default();
        let name = |id: &str| match look.accounts {
            Some(accounts) => accounts.name_of(id),
            None => id.to_owned(),
        };
        let from = look.active.map_or_else(|| "no account".to_owned(), name);
        // Followed whether or not the setting is on, so turning it on knows
        // which account to go back to.
        let (back_to, passed) = self.going_back(&switchable, look);
        let moving_on = self.moving_on(&switchable, &from, look);
        let next = if look.accounts.is_none() || look.unsettled {
            Next::Nothing
        } else {
            let next = self.pending.next(Situation {
                accounts: &switchable,
                active: look.active,
                now: look.now,
                mode: look.rules.mode,
                back_to,
                ahead: moving_on.to,
                turn_running: look.holding.is_some(),
            });
            self.held = None;
            next
        };
        let holding = look.holding.unwrap_or("turns running");
        let mut log = Vec::new();
        let mut waiting = None;
        let mut all_limited = None;
        let step = match next {
            Next::Nothing => Step::Nothing,
            Next::Switch {
                to,
                resume,
                reason,
                gave_up,
            } => {
                let past = moving_on.past.map(|past| past.to_string());
                log.push(switching_line(
                    &from,
                    to.name(),
                    reason,
                    resume.len(),
                    past.as_deref(),
                    gave_up.then_some(holding),
                ));
                Step::Switch {
                    to: to.id.clone(),
                    resume,
                    reason,
                }
            }
            // The account in use reset first: its credential stays, so the
            // runs carry on at once.
            Next::Resume(resume) => {
                log.push(format!(
                    "{from} reset first; resuming {} runs on it",
                    resume.len()
                ));
                self.told_all_limited = None;
                self.restored = None;
                Step::Resume(resume)
            }
            Next::AllLimited(wake) => {
                all_limited = Some(match wake {
                    Some(at) => format!("every account is at its limit; looking again at {at}"),
                    None => {
                        "every account is at its limit; looking again when limits arrive".to_owned()
                    }
                });
                if self.told_all_limited == Some(wake) {
                    Step::Nothing
                } else {
                    self.told_all_limited = Some(wake);
                    Step::TellAllLimited(wake)
                }
            }
            Next::Wait { to, until, reason } => {
                let name = to.name();
                waiting = Some(match reason {
                    Reason::Ahead => format!(
                        "waiting to move on from {from} to {name} before the warning ({}), until {until}: {holding}",
                        moving_on
                            .past
                            .as_ref()
                            .map_or_else(|| "it reached its threshold".to_owned(), reached)
                    ),
                    Reason::Back | Reason::Limit => format!(
                        "waiting to go back from {from} to {name}, until {until}: {holding}"
                    ),
                });
                self.held = Some(Held {
                    to: to.id.clone(),
                    until,
                    reason,
                });
                Step::Nothing
            }
        };
        log.extend(self.state("back", waiting.or(passed)));
        log.extend(self.state("all-limited", all_limited));
        log.extend(self.state("ahead", moving_on.state));
        Decision { step, log }
    }

    /// The higher account to go back to, or why it passes one over, as the
    /// switch log says it.
    fn going_back<'a>(
        &mut self,
        accounts: &'a [Account],
        look: Look<'_>,
    ) -> (Option<&'a Account>, Option<String>) {
        let Look { active, now, .. } = look;
        // Before the warning, going back to an account past its threshold
        // would only move on from it again.
        let before_warning = look.rules.before_warning();
        let eligible = |account: &Account| !before_warning || warning::past(account, now).is_none();
        let higher = self.back.observe(accounts, active, now, eligible);
        if !look.rules.on {
            return (None, None);
        }
        let passed = |name: &str, why: &str| Some(format!("not going back to {name}: {why}"));
        match higher {
            Some(higher) if !look.rules.return_to_higher => {
                (None, passed(higher.name(), "going back is off"))
            }
            Some(higher) if !self.auto.due(now) => (
                None,
                passed(higher.name(), "tern switched under a minute ago"),
            ),
            Some(higher) => (Some(higher), None),
            None if !look.rules.return_to_higher => (None, None),
            None => {
                let why = if let Some(above) = self.back.held_back(accounts, active, now, eligible)
                {
                    passed(above.name(), "it is past its threshold before the warning")
                } else if let Some(above) = self.back.passed_over(accounts, active, now) {
                    passed(above.name(), "tern did not see it at its limit")
                } else {
                    None
                };
                (None, why)
            }
        }
    }

    /// The account to move on to from `from`, the one in use, before the
    /// warning.
    fn moving_on<'a>(&self, accounts: &'a [Account], from: &str, look: Look<'_>) -> MovingOn<'a> {
        if !look.rules.before_warning() {
            return MovingOn::default();
        }
        match switching::ahead(accounts, look.active, look.now) {
            Ahead::Below => MovingOn::default(),
            Ahead::Stuck(past) => MovingOn {
                to: None,
                state: Some(format!(
                    "not moving on from {from} before the warning ({}): every other account is past its threshold, at its limit or holds too little to outlast it, so only the limit switches",
                    reached(&past)
                )),
                past: None,
            },
            Ahead::To { to, past } => {
                let held = if switching::hand_picked(self.hand_picked, look.now) {
                    Some("the user picked it under an hour ago")
                } else if !self.auto.due(look.now) {
                    Some("tern switched under a minute ago")
                } else {
                    None
                };
                MovingOn {
                    to: held.is_none().then_some(to),
                    state: held.map(|why| {
                        format!(
                            "not moving on from {from} before the warning ({}): {why}",
                            reached(&past)
                        )
                    }),
                    past: Some(past),
                }
            }
        }
    }

    /// `line` when the switch log is to get it as the state of `kind`, once
    /// until it changes. `None` ends the state, so the next one is written.
    fn state(&mut self, kind: &'static str, line: Option<String>) -> Option<String> {
        let Some(line) = line else {
            self.logged.remove(kind);
            return None;
        };
        if self.logged.get(kind) == Some(&line) {
            return None;
        }
        self.logged.insert(kind, line.clone());
        Some(line)
    }
}

impl Rules {
    /// Only "smart" moves on before the warning.
    fn before_warning(self) -> bool {
        self.on && self.mode == Mode::Smart
    }
}

/// What the switch log says of a switch from `from` to `to`: `past` is the
/// window that reached its threshold, and `gave_up` the turns it stopped
/// waiting for.
fn switching_line(
    from: &str,
    to: &str,
    reason: Reason,
    resuming: usize,
    past: Option<&str>,
    gave_up: Option<&str>,
) -> String {
    let past = past.unwrap_or("it reached its threshold");
    let gave_up = gave_up.map(|holding| {
        format!(
            "gave up waiting after {} minutes with {holding}",
            switching::WAIT_FOR_TURNS.as_mins()
        )
    });
    match (reason, gave_up) {
        (Reason::Limit, _) => format!(
            "switching from {from} to {to}: {from} is at its limit; resuming {resuming} runs"
        ),
        (Reason::Back, None) => format!(
            "switching from {from} back to {to}: its limit reset and no Claude turn is running"
        ),
        (Reason::Back, Some(gave_up)) => {
            format!("switching from {from} back to {to}: its limit reset; {gave_up}")
        }
        (Reason::Ahead, None) => format!(
            "switching from {from} to {to} before the warning ({past}): no Claude turn is running"
        ),
        (Reason::Ahead, Some(gave_up)) => {
            format!("switching from {from} to {to} before the warning ({past}): {gave_up}")
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use serde_json::json;

    use super::*;
    use crate::claude_accounts::Identity;

    const NOW: &str = "2026-12-01T12:00:00Z";
    const RESET: &str = "2026-12-01T13:00:00Z";
    /// A server on this Mac, with the setting on and nothing else under way.
    const SEEN: Seen = Seen {
        automatic: true,
        local: true,
        busy: false,
        read: true,
    };

    fn now() -> Timestamp {
        NOW.parse().unwrap()
    }

    fn after(seconds: i64) -> Timestamp {
        now() + SignedDuration::from_secs(seconds)
    }

    fn run(name: &str) -> Run {
        Run {
            server: "ws://fake".into(),
            thread: ThreadId(name.into()),
            run: RunId(format!("run-{name}")),
        }
    }

    fn limits(used: f64) -> UsageLimits {
        serde_json::from_value(json!({
            "checkedAt": NOW,
            "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
                          "usedPercent": used, "resetsAt": RESET }]
        }))
        .unwrap()
    }

    /// Accounts in the user's order, with how much of their session is used.
    fn accounts(used: &[(&str, f64)]) -> Accounts {
        let mut accounts = Accounts::default();
        for (id, used) in used {
            let identity = Identity {
                id: (*id).to_owned(),
                email: Some(format!("{id}@example.com")),
                organization: None,
            };
            accounts.add_in_folder(&identity, &format!("account-{id}"));
            accounts.record(id, &limits(*used));
        }
        accounts
    }

    fn look<'a>(accounts: &'a Accounts, active: &'a str, now: Timestamp) -> Look<'a> {
        Look {
            accounts: Some(accounts),
            active: Some(active),
            unsettled: false,
            rules: Rules {
                on: true,
                mode: Mode::InOrder,
                return_to_higher: true,
            },
            holding: None,
            now,
        }
    }

    #[test]
    fn a_limit_switches_once_and_resumes_what_it_stopped() {
        let accounts = accounts(&[("a", 100.), ("b", 10.)]);
        let mut switching = AutoSwitching::default();
        let stopped = switching.runs_stopped(vec![run("one")], SEEN, now());
        assert_eq!(stopped, Stopped::default(), "they wait for the switch");
        // Nothing moves until the account in use is known, and the switch
        // stays owed.
        let unsettled = Look {
            unsettled: true,
            ..look(&accounts, "a", now())
        };
        assert_eq!(switching.decide(unsettled).step, Step::Nothing);
        let decision = switching.decide(look(&accounts, "a", now()));
        assert_eq!(
            decision.step,
            Step::Switch {
                to: "b".into(),
                resume: vec![run("one")],
                reason: Reason::Limit,
            }
        );
        assert_eq!(
            decision.log,
            [
                "switching from a@example.com to b@example.com: a@example.com is at its limit; resuming 1 runs"
            ]
        );
        assert_eq!(
            switching.decide(look(&accounts, "b", now())).step,
            Step::Nothing
        );
    }

    #[test]
    fn a_limit_owes_no_switch_when_something_holds_it_and_the_log_says_so_once() {
        let mut switching = AutoSwitching::default();
        let off = Seen {
            automatic: false,
            ..SEEN
        };
        let full = [limits(100.)];
        let line = "not switching away from Claude's limit: automatic switching is off";
        assert_eq!(
            switching.limits_arrived(&full, off, now()).as_deref(),
            Some(line)
        );
        assert_eq!(switching.limits_arrived(&full, off, now()), None);
        // Room again ends the state, so the next limit is said anew.
        assert_eq!(switching.limits_arrived(&[limits(1.)], off, now()), None);
        assert_eq!(
            switching.limits_arrived(&full, off, now()).as_deref(),
            Some(line)
        );
        for (seen, why) in [
            (
                Seen {
                    local: false,
                    ..SEEN
                },
                "the server is not on this computer",
            ),
            (Seen { busy: true, ..SEEN }, "another account step"),
            (
                Seen {
                    read: false,
                    ..SEEN
                },
                "have not been read yet",
            ),
        ] {
            let stopped = switching.runs_stopped(vec![run("one")], seen, now());
            assert!(stopped.resume.is_empty() && stopped.late.is_none());
            assert!(stopped.log[0].contains(why), "{:?}", stopped.log);
        }
        let accounts = accounts(&[("a", 100.), ("b", 10.)]);
        assert_eq!(
            switching.decide(look(&accounts, "a", now())).step,
            Step::Nothing
        );
    }

    #[test]
    fn a_run_under_way_at_a_switch_by_hand_resumes_when_it_stops_just_after() {
        let mut switching = AutoSwitching::default();
        let running = [run("under-way"), run("long")];
        switching.switched(Why::Hand, Some("a"), running.into(), now());
        assert!(switching.sign_in_is_stale(after(-1)));
        assert!(!switching.sign_in_is_stale(now()));
        // The setting is off: the user's own switch resumes them all the
        // same, but not one that began on the new account.
        let off = Seen {
            automatic: false,
            ..SEEN
        };
        let runs = vec![run("under-way"), run("new")];
        let late = switching.runs_stopped(runs, off, after(2)).late.unwrap();
        assert_eq!(late.runs, [run("under-way")]);
        assert_eq!(late.at, after(5));
        assert_eq!(switching.resumes_late(late.switched), Some(true));
        // Long after, it still stopped on the account left, and holds that
        // one until then.
        assert_eq!(switching.left_on("a").collect::<Vec<_>>(), [&run("long")]);
        let stopped = switching.runs_stopped(vec![run("long")], SEEN, after(600));
        assert_eq!(stopped.resume, [run("long")]);
        assert_eq!(switching.left_on("a").count(), 0);
        assert!(!switching.pending.is_limited(), "it owes no switch");
        // Another switch takes the late resume back.
        switching.switched_outside(after(700));
        assert_eq!(switching.resumes_late(late.switched), None);
    }

    #[test]
    fn a_run_left_twice_stays_the_first_accounts() {
        let mut switching = AutoSwitching::default();
        switching.switched(Why::Limit, Some("a"), [run("long")].into(), now());
        switching.switched(Why::Limit, Some("b"), [run("long")].into(), after(90));
        assert_eq!(switching.left_on("a").count(), 1);
        assert_eq!(switching.left_on("b").count(), 0);
    }

    #[test]
    fn going_back_waits_for_the_turns_running_and_gives_up_after_a_while() {
        let mut switching = AutoSwitching::default();
        let full = accounts(&[("a", 100.), ("b", 10.)]);
        switching.decide(look(&full, "b", now()));
        let reset = accounts(&[("a", 0.), ("b", 10.)]);
        let holding = |at| Look {
            holding: Some("1 Claude turns under way"),
            ..look(&reset, "b", at)
        };
        let decision = switching.decide(holding(now()));
        assert_eq!(decision.step, Step::Nothing);
        assert_eq!(decision.log.len(), 1, "{:?}", decision.log);
        let held = switching.held().unwrap();
        assert_eq!((held.to.as_str(), held.reason), ("a", Reason::Back));
        assert_eq!(held.until, now() + switching::WAIT_FOR_TURNS);
        let again = switching.decide(holding(after(5)));
        assert!(again.log.is_empty(), "the wait is said once");
        let gave_up = switching.decide(holding(after(600)));
        assert!(matches!(gave_up.step, Step::Switch { to, .. } if to == "a"));
        assert!(gave_up.log[0].contains("gave up waiting after 10 minutes"));
        assert!(switching.held().is_none());
    }

    #[test]
    fn an_account_the_user_picked_is_not_moved_on_from_for_an_hour() {
        let accounts = accounts(&[("a", 97.), ("b", 0.)]);
        let smart = |at| {
            let look = look(&accounts, "a", at);
            Look {
                rules: Rules {
                    mode: Mode::Smart,
                    ..look.rules
                },
                ..look
            }
        };
        let mut switching = AutoSwitching::default();
        switching.switched(Why::Hand, None, HashSet::new(), after(-3000));
        let decision = switching.decide(smart(now()));
        assert_eq!(decision.step, Step::Nothing);
        assert!(decision.log[0].ends_with("the user picked it under an hour ago"));
        // Picked longer ago.
        let mut switching = AutoSwitching::default();
        switching.switched(Why::Hand, None, HashSet::new(), after(-3600));
        let decision = switching.decide(smart(now()));
        assert!(matches!(
            decision.step,
            Step::Switch { to, reason: Reason::Ahead, .. } if to == "b"
        ));
    }

    #[test]
    fn every_account_at_its_limit_is_told_once_until_a_switch() {
        let accounts = accounts(&[("a", 100.), ("b", 100.)]);
        let mut switching = AutoSwitching::default();
        switching.runs_stopped(vec![run("one")], SEEN, now());
        let wake = RESET.parse::<Timestamp>().unwrap() + switching::AFTER_RESET;
        let decision = switching.decide(look(&accounts, "a", now()));
        assert_eq!(decision.step, Step::TellAllLimited(Some(wake)));
        assert_eq!(switching.all_limited(), Some(Some(wake)));
        let again = switching.decide(look(&accounts, "a", after(5)));
        assert_eq!((again.step, again.log), (Step::Nothing, Vec::new()));
        // Turning the setting off drops the wait and the runs in it.
        let off = look(&accounts, "a", after(6));
        let off = Look {
            rules: Rules {
                on: false,
                ..off.rules
            },
            ..off
        };
        assert_eq!(switching.decide(off).step, Step::Nothing);
        assert_eq!(switching.all_limited(), None);
    }

    #[test]
    fn a_wait_tern_closed_in_resumes_the_runs_it_finds_stopped() {
        let accounts = accounts(&[("a", 100.), ("b", 100.)]);
        let mut switching = AutoSwitching::default();
        switching.loaded(&accounts);
        assert!(switching.waited());
        switching.restore([run("one")]);
        let reset = RESET.parse::<Timestamp>().unwrap() + SignedDuration::from_secs(60);
        assert_eq!(
            switching.decide(look(&accounts, "a", reset)).step,
            Step::Resume(vec![run("one")])
        );
        assert!(!switching.waited());
    }
}
