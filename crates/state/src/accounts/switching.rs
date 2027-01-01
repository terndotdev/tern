//! Switching Claude between the accounts, by hand and at a usage limit by itself, and what
//! goes on then of the runs that a limit stopped. Which account and when is decided in
//! `tern_providers::claude_auto_switch`.
//!
//! A run that goes on costs the user's usage, so there are three ways and no other. One
//! that stopped on an account left long before goes on at once. Those that waited for a
//! switch do [`RESUME_AFTER`] it, unless another switch comes first. And one that stopped
//! just after a switch does a little later, if that switch still holds. Each is looked at
//! once more right before ([`State::resume_runs`]).

use std::time::Duration;

use jiff::Timestamp;
use tern_connections::local_server;
use tern_connections::servers::ServerKey;
use tern_core::Instant;
use tern_core::command::continue_run;
use tern_protocol::server::ServerProvider;
use tern_protocol::usage_limits::UsageLimits;
use tern_providers::claude_accounts::{Accounts, LimitedRuns, RESUME_AFTER, ShownName};
use tern_providers::claude_auto_switch::{
    AutoSwitching, Late, Look, Reached, Rules, Run, Seen, Step, Why,
};
use tern_providers::claude_homes;
use tern_providers::claude_switch as switching;

use super::super::notice::Notice;
use super::super::{Link, Out, Request, Server, ServerId, State};
use super::{AccountEffect, AccountNews, log, tell};

/// What the user set that decides about the accounts, as the preferences have it now.
#[derive(Debug, Clone)]
pub struct AccountPrefs {
    pub rules: Rules,
    /// The address of the server that tern runs on this computer.
    pub own_server: String,
}

pub(super) struct Switching {
    prefs: AccountPrefs,
    /// The switch tern owes and the runs it left, by hand or by itself.
    auto: AutoSwitching,
    /// The account the user switched to while Claude turns ran, until those turns end on
    /// the account they started with.
    running: Option<ShownName>,
    /// The servers here whose threads came for the first time, whose runs a limit stopped
    /// wait again when tern closed waiting.
    to_restore: Vec<ServerKey>,
    /// With every account at its limit, when the soonest one resets.
    look_again: Option<LookAgain>,
    /// What goes on after the last switch.
    resume: Option<Resume>,
    /// What stopped just after a switch, and when it goes on.
    late: Vec<(Instant, Late)>,
    /// What the footer was last told of a switch that waits for the turns running.
    said_going_back: Option<Notice>,
}

struct LookAgain {
    at: Timestamp,
    /// The same by the clock the window waits by, until it looked.
    due: Option<Instant>,
}

struct Resume {
    at: Instant,
    runs: Vec<Run>,
    by_hand: bool,
}

/// The time on the window's clock that is `at` on the computer's, where both are `now`.
fn instant(at: Timestamp, now: Instant, time: Timestamp) -> Instant {
    now + Duration::try_from(at.duration_since(time)).unwrap_or_default()
}

impl Switching {
    pub(super) fn new(prefs: AccountPrefs) -> Self {
        Self {
            prefs,
            auto: AutoSwitching::default(),
            running: None,
            to_restore: Vec::new(),
            look_again: None,
            resume: None,
            late: Vec::new(),
            said_going_back: None,
        }
    }

    pub(super) fn set(&mut self, prefs: AccountPrefs) {
        self.prefs = prefs;
    }

    pub(super) fn loaded(&mut self, list: &Accounts) {
        self.auto.loaded(list);
    }

    pub(super) fn reordered(&mut self, list: &Accounts, time: Timestamp) {
        self.auto.reordered(list, time);
    }

    /// Whether a look at the sign-in that began at `checked_at` may name the account that
    /// was left since.
    pub(super) fn is_stale(&self, checked_at: Timestamp) -> bool {
        self.auto.sign_in_is_stale(checked_at)
    }

    /// Claude signed in to another account outside tern, for which nothing goes on.
    pub(super) fn switched_outside(&mut self, time: Timestamp) {
        self.auto.switched_outside(time);
        self.resume = None;
    }

    pub(super) fn running(&self) -> Option<&ShownName> {
        self.running.as_ref()
    }

    /// The account to go back to, by its id, and when that happens at the latest.
    pub(super) fn held(&self) -> Option<(&str, Timestamp)> {
        let held = self.auto.held()?;
        Some((&held.to, held.until))
    }

    pub(super) fn all_limited(&self) -> Option<Option<Timestamp>> {
        self.auto.all_limited()
    }

    /// When something of it is due.
    pub(super) fn wakes(&self) -> Option<Instant> {
        let looks = self.look_again.as_ref().and_then(|look| look.due);
        let resumes = self.resume.as_ref().map(|resume| resume.at);
        let late = self.late.iter().map(|(at, _)| *at);
        looks.into_iter().chain(resumes).chain(late).min()
    }
}

impl State {
    /// Takes in the limits that a server here sent: notes them as those of the account in
    /// use, and switches when Claude is at its limit and the user has tern do that.
    pub(in super::super) fn claude_limits_came(
        &mut self,
        id: ServerId,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        let Some(key) = self.key_of(id).cloned() else {
            return;
        };
        if !local_server::is_loopback(key.origin()) {
            return;
        }
        let Some(server) = self.servers.get(&key) else {
            return;
        };
        let Some(config) = server.config() else {
            return;
        };
        let auto = &self.window.claude().switching.auto;
        let fresh: Vec<UsageLimits> = claude_homes::with_limits(config)
            .filter_map(|provider| provider.usage_limits.clone())
            .filter(|limits| auto.fresh(&limits.checked_at))
            .collect();
        let shared = self.shared_claude(&key, server);
        let comparison =
            shared.and_then(|shared| server.usage_reports().get(&shared.instance_id).cloned());
        self.record_limits(id, &fresh, comparison.as_ref(), out);
        if fresh.is_empty() {
            return;
        }
        let seen = self.limit_seen(&key);
        let auto = &mut self.window.claude_mut().switching.auto;
        if let Some(line) = auto.limits_arrived(&fresh, seen, time) {
            log(line, out);
        }
        self.run_auto_switch(now, time, out);
    }

    /// Takes in the limits that the servers sent last, as the accounts or the one in use
    /// are known only now.
    pub(super) fn reread_limits(&mut self, now: Instant, time: Timestamp, out: &mut Out) {
        let servers: Vec<ServerId> = self.servers.iter().map(|(_, server)| server.id()).collect();
        for server in servers {
            self.claude_limits_came(server, now, time, out);
        }
    }

    /// Takes in a server's threads: notes the Claude runs that a usage limit stopped, and
    /// has them switched and resumed when the user has tern do that.
    pub(in super::super) fn claude_runs_changed(
        &mut self,
        id: ServerId,
        now: Instant,
        time: Timestamp,
        out: &mut Out,
    ) {
        let Some((key, server)) = self.keyed_mut(id) else {
            return;
        };
        let is_first_look = !server.limited_runs().primed();
        let stopped = server.see_limited_runs();
        if !stopped.is_empty() {
            let runs = stopped.into_iter().map(|(thread, run)| Run {
                server: key.origin().to_owned(),
                thread,
                run,
            });
            let runs = runs.collect();
            let seen = self.limit_seen(&key);
            let switching = &mut self.window.claude_mut().switching;
            let stopped = switching.auto.runs_stopped(runs, seen, time);
            let late = stopped.late.into_iter();
            switching
                .late
                .extend(late.map(|late| (instant(late.at, now, time), late)));
            for line in stopped.log {
                log(line, out);
            }
            self.resume_runs(stopped.resume, true, out);
        }
        if is_first_look && local_server::is_loopback(key.origin()) {
            self.window.claude_mut().switching.to_restore.push(key);
            self.restore_wait();
        }
        self.run_auto_switch(now, time, out);
    }

    /// What holds an automatic switch at a limit seen on `from` now.
    fn limit_seen(&self, from: &ServerKey) -> Seen {
        let claude = self.window.claude();
        Seen {
            automatic: claude.switching.prefs.rules.on,
            local: local_server::is_loopback(from.origin()),
            busy: claude.step.is_some(),
            read: claude.list.is_some(),
        }
    }

    /// Takes back the wait tern was in when it closed, with every account at its limit: the
    /// runs a limit stopped on each server here, as its first look found them, wait for an
    /// account to reset again.
    pub(super) fn restore_wait(&mut self) {
        let claude = self.window.claude_mut();
        if claude.list.is_none() {
            return;
        }
        let switching = &mut claude.switching;
        let servers = std::mem::take(&mut switching.to_restore);
        if !switching.auto.waited() || !switching.prefs.rules.on {
            return;
        }
        for key in servers {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            let stopped = server.limited_runs().stopped();
            switching.auto.restore(stopped.map(|(thread, run)| Run {
                server: key.origin().to_owned(),
                thread: thread.clone(),
                run: run.clone(),
            }));
        }
    }

    /// Makes the automatic switch that tern owes, as [`AutoSwitching::decide`] decides it.
    /// It runs where something came that it goes by, not after every input.
    pub(super) fn run_auto_switch(&mut self, now: Instant, time: Timestamp, out: &mut Out) {
        let holding = self.claude_turns_holding();
        let claude = self.window.claude_mut();
        let unsettled = claude.step.is_some() || !claude.watched;
        let switching = &mut claude.switching;
        if holding.is_none() {
            switching.running = None;
        }
        let decision = switching.auto.decide(Look {
            accounts: claude.list.as_ref(),
            active: claude.signed_in.as_deref(),
            unsettled,
            rules: switching.prefs.rules,
            holding: holding.as_deref(),
            now: time,
        });
        // The limits that the servers read again bring the next look where no account says
        // when it resets.
        let wake = switching.auto.all_limited().flatten();
        if switching.look_again.as_ref().map(|look| look.at) != wake {
            switching.look_again = wake.map(|at| LookAgain {
                at,
                due: Some(instant(at, now, time)),
            });
        }
        for line in decision.log {
            log(line, out);
        }
        match decision.step {
            Step::Nothing => {}
            Step::Switch { to, resume, reason } => {
                self.switch_account(to, resume, reason.into(), out);
            }
            Step::Resume(runs) => {
                let resumes = !runs.is_empty();
                tell(
                    AccountEffect::Tell(AccountNews::LimitReset { resumes }),
                    out,
                );
                self.resume_runs(runs, false, out);
            }
            Step::TellAllLimited(until) => {
                tell(AccountEffect::Tell(AccountNews::AllLimited(until)), out);
            }
        }
    }

    /// What holds going back up the order, as the switch log says it: the first server here
    /// that may be running a Claude turn, and the threads running one. One that still
    /// connects, or whose threads have not all arrived, may be.
    fn claude_turns_holding(&self) -> Option<String> {
        self.local_servers().find_map(|(key, server)| {
            let label = key.label();
            match server.link() {
                Link::Connecting => Some(format!("{label} is connecting")),
                Link::Connected if !server.shell().synchronized => {
                    Some(format!("the threads of {label} have not all arrived"))
                }
                Link::Connected => {
                    let threads = server.shell().threads.iter();
                    let is_claude = |thread: &_| claude_homes::is_claude(thread, server.config());
                    let running = threads
                        .filter(|thread| switching::turn_running([*thread], is_claude))
                        .map(|thread| thread.id.as_str());
                    let running: Vec<&str> = running.collect();
                    (!running.is_empty()).then(|| {
                        format!(
                            "{} Claude turns under way on {label} ({})",
                            running.len(),
                            running.join(", ")
                        )
                    })
                }
                Link::Disconnected(_) | Link::Unencrypted => None,
            }
        })
    }

    /// Takes in that Claude runs with the account `to` now, no longer with `left`: tells
    /// the user, and has `resume` go on once the servers run it there, by when their
    /// sessions have dropped the account before.
    pub(super) fn claude_switched(
        &mut self,
        to: &str,
        left: Option<&str>,
        mut resume: Vec<Run>,
        why: Why,
        (now, time): (Instant, Timestamp),
        out: &mut Out,
    ) {
        let reached = self.runs_reached();
        let by_hand = why == Why::Hand;
        if by_hand {
            resume.extend(reached.stopped);
        }
        let name = self.shown_account(to);
        let runs_on = self.claude_turns_holding().is_some();
        let switching = &mut self.window.claude_mut().switching;
        switching.auto.switched(why, left, reached.running, time);
        switching.running = None;
        let news = if !resume.is_empty() {
            Some(AccountNews::SwitchedResuming(name))
        } else {
            match why {
                Why::Limit => Some(AccountNews::Switched(name)),
                Why::Back => Some(AccountNews::WentBack(name)),
                // A turn under way finishes on the account it started with.
                Why::Hand | Why::AfterAdding if runs_on => {
                    switching.running = Some(name.clone());
                    Some(AccountNews::SwitchedWhileRunning(name))
                }
                Why::Hand | Why::AfterAdding => None,
            }
        };
        switching.resume = (!resume.is_empty()).then(|| Resume {
            at: now + RESUME_AFTER,
            runs: resume,
            by_hand,
        });
        if let Some(news) = news {
            tell(AccountEffect::Tell(news), out);
        }
    }

    /// The runs on the servers here that a switch reaches.
    fn runs_reached(&self) -> Reached {
        let homes = self.window.claude().homes();
        let mut reached = Reached::default();
        for (key, server) in self.local_servers() {
            if server.is_connected() {
                let threads = &server.shell().threads;
                reached.add(&homes, key.origin(), threads, server.config());
            }
        }
        reached
    }

    /// Has each of `runs` go on that its limit still stops, whose server can be asked now.
    /// After a switch by hand that is any the rows show so, else those that were seen to
    /// stop.
    fn resume_runs(&self, runs: Vec<Run>, by_hand: bool, out: &mut Out) {
        let homes = self.window.claude().homes();
        for Run {
            server,
            thread,
            run,
        } in runs
        {
            let server = self.servers.get(&ServerKey(server));
            let Some(server) = server.filter(|server| server.is_connected()) else {
                continue;
            };
            let row = server.shell().threads.iter().find(|row| row.id == thread);
            if row.is_some_and(|row| !LimitedRuns::resumed_after_switch(row)) {
                continue;
            }
            let is_held = if by_hand {
                row.is_some_and(|row| {
                    LimitedRuns::stopped_run(row) == Some(&run) && homes.moves(row, server.config())
                })
            } else {
                server.limited_runs().still_limited(&thread, &run)
            };
            if is_held {
                out.requests.push(Request::Dispatch {
                    server: server.id(),
                    command: Box::new(continue_run(thread, run)),
                });
            }
        }
    }

    /// Has go on what is due by `now`, as the window wakes, and looks again at the accounts
    /// as the soonest one resets.
    pub(super) fn wake_switching(&mut self, now: Instant, time: Timestamp, out: &mut Out) {
        let switching = &mut self.window.claude_mut().switching;
        let due = switching.late.extract_if(.., |(at, _)| *at <= now);
        let late: Vec<Late> = due.map(|(_, late)| late).collect();
        if let Some(resume) = switching.resume.take_if(|resume| resume.at <= now) {
            self.resume_runs(resume.runs, resume.by_hand, out);
        }
        for late in late {
            let auto = &self.window.claude().switching.auto;
            if let Some(by_hand) = auto.resumes_late(late.switched) {
                self.resume_runs(late.runs, by_hand, out);
            }
        }
        let look = self.window.claude_mut().switching.look_again.as_mut();
        let due = look.and_then(|look| look.due.take_if(|due| *due <= now));
        if due.is_some() {
            self.run_auto_switch(now, time, out);
        }
    }

    /// Whether a turn that was under way when Claude left the account `id` still runs in
    /// its folder.
    pub(super) fn has_run_left_on(&self, id: &str) -> bool {
        let mut left = self.window.claude().switching.auto.left_on(id);
        left.any(|left| {
            let server = self.servers.get(&ServerKey(left.server.clone()));
            let rows = server.map_or(&[][..], |server| &server.shell().threads);
            rows.iter().any(|row| {
                row.id == left.thread
                    && row.latest_run_id.as_ref() == Some(&left.run)
                    && switching::turn_running([row], |_| true)
            })
        })
    }

    /// The Claude instance of the server at `key` that runs with the account in use, if
    /// that is known: tern's own server reports the account's email for the sign-in that
    /// all share.
    pub fn shared_claude<'a>(
        &self,
        key: &ServerKey,
        server: &'a Server,
    ) -> Option<&'a ServerProvider> {
        let claude = self.window.claude();
        if key.origin() != claude.switching.prefs.own_server {
            return None;
        }
        let (id, list) = (claude.signed_in.as_deref()?, claude.list.as_ref()?);
        let provider = claude
            .homes()
            .signed_in_provider(list, id, server.config()?)?;
        let limits = server.usage_reports().get(&provider.instance_id);
        limits
            .is_none_or(|limits| claude.switching.auto.fresh(&limits.checked_at))
            .then_some(provider)
    }

    /// The account that Claude goes back to once the turns running end, and when it does at
    /// the latest.
    pub fn going_back(&self) -> Option<(ShownName, Timestamp)> {
        let (to, until) = self.window.claude().switching.held()?;
        Some((self.shown_account(to), until))
    }

    /// What the footer was last told of that.
    pub fn said_going_back(&self) -> Option<&Notice> {
        self.window.claude().switching.said_going_back.as_ref()
    }

    /// Has the footer say `notice` of it, or no longer what it was told, unless it says
    /// something else by now.
    pub(super) fn say_going_back(&mut self, notice: Option<Notice>) {
        let said = &mut self.window.claude_mut().switching.said_going_back;
        let before = std::mem::replace(said, notice.clone());
        if notice.is_some() {
            self.window.say(notice);
        } else if before.is_some_and(|before| {
            self.window
                .notice()
                .is_some_and(|notice| notice.says == before.says)
        }) {
            self.window.say(None);
        }
    }
}
