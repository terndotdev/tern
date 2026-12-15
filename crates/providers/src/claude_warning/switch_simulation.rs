//! Whether "smart" switching makes the user hit a limit sooner, or get less
//! work done, than "in order" with two accounts. Each run drives the rules
//! tern switches by ([`claude_switch::ahead`], [`claude_switch::pick`] and
//! [`Pending`]) minute by minute, under a task heavy enough to fill both
//! accounts' 5-hour windows before either resets, until both are full.
//!
//! `cargo test -p tern-providers simulation -- --nocapture` prints what
//! each pair of accounts came to.

use jiff::{SignedDuration, Timestamp};

use super::{SESSION, simulation::limits};
use crate::claude_accounts::{Account, Accounts, Home, plan_size};
use crate::claude_switch::{self, Ahead, Mode, Next, Pending, Reason, Situation};

const PRO: &str = "pro";
const MAX_5X: &str = "default_claude_max_5x";

/// Minutes and points closer than this are equal.
const CLOSE: f64 = 1e-6;

/// How heavy the task is, how often tern reads the limits, how long a turn
/// runs and what a switch costs.
#[derive(Debug, Clone, Copy)]
struct Load {
    /// Minutes the task takes to fill a Pro 5-hour window.
    fills_pro: usize,
    /// Minutes between readings of the account in use.
    reading: usize,
    /// Minutes a turn runs; moving on waits for one to end.
    turn: usize,
    /// What rebuilding the prompt cache after a switch uses, in points of a
    /// Pro 5-hour window.
    rebuild: f64,
}

/// The 360 loads each pair of accounts runs under.
fn loads() -> Vec<Load> {
    let mut loads = Vec::new();
    for fills_pro in [20, 30, 45] {
        for reading in 1..=5 {
            for turn in 3..=10 {
                for rebuild in [1., 4., 8.] {
                    loads.push(Load {
                        fills_pro,
                        reading,
                        turn,
                        rebuild,
                    });
                }
            }
        }
    }
    loads
}

/// What a run came to.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Outcome {
    /// The minutes until an account in use was first full.
    first_limit: f64,
    /// The work done until both were full, in points of a Pro 5-hour
    /// window, without what the switches used.
    work: f64,
    switches: u32,
    /// Those made ahead of the warning.
    ahead: u32,
}

/// Runs `load` on two accounts, each `(plan, percent used)`, the first in
/// use, in `mode`. Both windows reset after 5 hours, when the run is over,
/// so no reset adds room.
fn run(load: Load, pair: [(&str, f64); 2], mode: Mode) -> Outcome {
    let start: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    let end = start + SESSION.length;
    let ids = ["a", "b"];
    let sizes = pair.map(|(plan, _)| plan_size(Some(plan)));
    let mut used = pair.map(|(_, used)| used);
    let mut accounts = Accounts {
        accounts: std::array::from_fn::<_, 2, _>(|at| Account {
            id: ids[at].to_owned(),
            label: None,
            email: None,
            organization: None,
            home: Home::Default,
            limits: None,
            comparison_limits: None,
            plan: Some(pair[at].0.to_owned()),
        })
        .to_vec(),
        ..Accounts::default()
    };
    for (id, used) in ids.iter().zip(used) {
        accounts.record(id, &limits(&SESSION, used.floor(), start, end));
    }
    let rate = 100. / load.fills_pro as f64;
    let mut pending: Pending<()> = Pending::default();
    let mut active = 0;
    let mut first_limit = None;
    let mut outcome = Outcome::default();
    for minute in 1..=300 {
        let now = start + SignedDuration::from_mins(minute as i64);
        let left = (100. - used[active]) * sizes[active];
        let done = rate.min(left);
        outcome.work += done;
        used[active] += done / sizes[active];
        let full = done >= left;
        if full {
            used[active] = 100.;
            first_limit.get_or_insert((minute - 1) as f64 + left / rate);
            pending.limit_hit([]);
        }
        if full || minute % load.reading == 0 {
            let seen = used[active].floor();
            accounts.record(ids[active], &limits(&SESSION, seen, now, end));
        }
        let ahead = match mode {
            Mode::Smart => match claude_switch::ahead(&accounts.accounts, Some(ids[active]), now) {
                Ahead::To { to, .. } => Some(to),
                Ahead::Below | Ahead::Stuck(_) => None,
            },
            Mode::InOrder => None,
        };
        let next = pending.next(Situation {
            accounts: &accounts.accounts,
            active: Some(ids[active]),
            now,
            mode,
            back_to: None,
            ahead,
            turn_running: minute % load.turn != 0,
        });
        match next {
            Next::Switch { to, reason, .. } => {
                active = ids.iter().position(|id| *id == to.id).unwrap();
                used[active] = (used[active] + load.rebuild / sizes[active]).min(100.);
                outcome.switches += 1;
                outcome.ahead += u32::from(reason == Reason::Ahead);
            }
            Next::AllLimited(_) => {
                outcome.first_limit = first_limit.unwrap();
                return outcome;
            }
            Next::Nothing | Next::Wait { .. } | Next::Resume(_) => {}
        }
    }
    panic!("{load:?} on {pair:?} did not fill both accounts");
}

/// Runs every load on `pair` in both modes, prints how they compare, and
/// returns each load with "in order" and "smart".
fn compare(pair: [(&str, f64); 2]) -> Vec<(Load, Outcome, Outcome)> {
    let runs: Vec<_> = loads()
        .into_iter()
        .map(|load| {
            let in_order = run(load, pair, Mode::InOrder);
            (load, in_order, run(load, pair, Mode::Smart))
        })
        .collect();
    let count =
        |of: fn(&Outcome, &Outcome) -> bool| runs.iter().filter(|(_, a, b)| of(a, b)).count();
    eprintln!(
        "{pair:?}: of {} runs, smart moved on ahead in {}, hit its first limit sooner in {} and later in {}, and did less work in {}",
        runs.len(),
        count(|_, smart| smart.ahead > 0),
        count(|order, smart| smart.first_limit < order.first_limit - CLOSE),
        count(|order, smart| smart.first_limit > order.first_limit + CLOSE),
        count(|order, smart| smart.work < order.work - CLOSE),
    );
    runs
}

#[test]
fn smart_on_the_larger_plan_does_as_well_as_in_order() {
    for (load, in_order, smart) in compare([(MAX_5X, 0.), (PRO, 0.)]) {
        assert!(
            smart.first_limit >= in_order.first_limit - CLOSE
                && smart.work >= in_order.work - CLOSE,
            "{load:?}: smart {smart:?} against in order {in_order:?}"
        );
    }
}

#[test]
fn smart_never_hits_the_first_limit_sooner() {
    // Shares used around where another account stops holding enough, some
    // of them part of a point over what tern reads. Two unused Max 5x
    // windows would outlast the run.
    let pairs = [
        [(PRO, 0.), (MAX_5X, 0.)],
        [(PRO, 0.), (PRO, 0.)],
        [(PRO, 0.), (PRO, 60.)],
        [(PRO, 0.), (PRO, 64.9)],
        [(PRO, 0.), (PRO, 66.9)],
        [(MAX_5X, 60.), (MAX_5X, 30.)],
        [(MAX_5X, 60.), (MAX_5X, 66.9)],
    ];
    for pair in pairs {
        for (load, in_order, smart) in compare(pair) {
            assert!(
                smart.first_limit >= in_order.first_limit - CLOSE,
                "{pair:?}, {load:?}: smart {smart:?} against in order {in_order:?}"
            );
            // Moving on leaves some room behind, and going back for it at
            // the limit is one more switch, so one more cache to rebuild.
            let more = f64::from(smart.ahead) * load.rebuild;
            assert!(
                smart.ahead <= 1 && smart.work >= in_order.work - more - CLOSE,
                "{pair:?}, {load:?}: smart {smart:?} against in order {in_order:?}"
            );
        }
    }
}
